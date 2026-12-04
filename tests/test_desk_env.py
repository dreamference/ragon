"""Exercise the desk commands in a temporary bundle with a fake host PATH."""

import contextlib
import fcntl
import json
import os
import runpy
import shlex
import shutil
import signal
import subprocess
import sys
import textwrap
import time
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass
from pathlib import Path

import pytest

BIN = Path(__file__).resolve().parents[1] / "ragon-rs" / "desk-env" / "bin"
REFUSAL = (
    "This package is not part of Ragon's desk tools. "
    "Ask the user to run `ragon desk add <package>`."
)
pytestmark = pytest.mark.skipif(os.name == "nt", reason="exercises the POSIX bundle entry points")


@dataclass
class Desk:
    root: Path
    native: Path
    env: dict[str, str]

    def run(self, *args: str, input_bytes: bytes | None = None) -> subprocess.CompletedProcess:
        return subprocess.run(
            [str(self.root / "bin" / args[0]), *args[1:]],
            input=input_bytes,
            capture_output=True,
            env=self.env,
            cwd=self.root.parent,
            timeout=10,
            check=False,
        )

    def host_tool(self, name: str, source: str) -> None:
        _executable(self.native / name, f"#!{sys.executable}\n" + textwrap.dedent(source))


def _executable(path: Path, contents: str) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(contents, encoding="utf-8")
    path.chmod(0o755)


def _distribution(site: Path, name: str, version: str) -> None:
    info = site / f"{name}-{version}.dist-info"
    info.mkdir(parents=True)
    (info / "METADATA").write_text(f"Name: {name}\nVersion: {version}\n", encoding="utf-8")


@pytest.fixture
def desk(tmp_path) -> Desk:
    home = tmp_path / "home with spaces"
    root = home / ".ragon" / "desk"
    shutil.copytree(BIN, root / "bin", symlinks=True, ignore=shutil.ignore_patterns("__pycache__"))
    (root / ".conversion.lock").touch()
    native = tmp_path / "host-bin"
    native.mkdir()
    site = root / "python" / "fake-site"
    _distribution(site, "Example_Package", "1.2")
    _distribution(root / "extra", "Extra_Package", "2.0")
    dependency_paths = [
        path for path in sys.path if path.endswith(("site-packages", "dist-packages"))
    ]
    # The fixture delegates execution to pytest's Python while substituting the bundle's metadata.
    bootstrap = textwrap.dedent(f"""\
        import os, runpy, sys, sysconfig
        from pathlib import Path
        is_file = Path.is_file
        Path.is_file = lambda path: (
            is_file(path) and not path.is_relative_to("/Applications")
        )
        if platform := os.environ.get("DESK_TEST_PLATFORM"):
            sys.platform = platform
        if rlimit_error := os.environ.get("DESK_TEST_RLIMIT_ERROR"):
            import resource

            def _fail_rlimit(*_args):
                if rlimit_error == "unexpected":
                    raise AssertionError("setrlimit called unexpectedly")
                raise ValueError(rlimit_error)

            resource.setrlimit = _fail_rlimit
        sys.argv = sys.argv[1:]
        sysconfig.get_path = lambda *a, **k: {str(site)!r}
        sys.path.extend({dependency_paths!r})
        runpy.run_path(sys.argv[0], run_name="__main__")
        """)
    executable = shlex.quote(sys.executable)
    invocation = shlex.quote(bootstrap)
    _executable(
        root / "python" / "bin" / "python3",
        f"""#!/bin/sh
if [ "$1" = -I ] && [ "$2" = -S ]; then
    shift 3
    exec {executable} -I -S -B -c {invocation} "$@"
fi
if [ "${{DESK_TEST_NO_RAW_PIP:-}}" = 1 ]; then
    for argument do
        case "$argument" in
            pip|pip.*|*-*mpip*|ensurepip) exit 93 ;;
        esac
    done
fi
exec {executable} "$@"
""",
    )
    env = {
        **os.environ,
        "HOME": str(home),
        "PATH": os.pathsep.join(map(str, (root / "bin", native))),
        "XDG_RUNTIME_DIR": str(tmp_path / "no-dbus"),
        "PYTHONDONTWRITEBYTECODE": "1",
    }
    return Desk(root, native, env)


@pytest.mark.parametrize("command", [("pip", "install"), ("uv", "pip", "install")])
def test_satisfies_only_installed_requirements(desk, command):
    result = desk.run(*command, "example.package>=1,<2", "extra_package==2.0")
    assert result.returncode == 0, result.stderr
    assert result.stdout.decode().splitlines() == [
        "Requirement already satisfied: example.package (1.2)",
        "Requirement already satisfied: extra_package (2.0)",
    ]


@pytest.mark.parametrize("command", [("pip", "install"), ("uv", "pip", "install")])
@pytest.mark.parametrize(
    "arguments",
    [
        (),
        ("absent-package",),
        ("example-package>=2",),
        ("example-package===invalid",),
        ("example-package", "not-installed"),
        ("example-package", "--index-url", "https://example.invalid"),
        ("--extra-index-url=https://example.invalid", "example-package"),
        ("--target", ".", "example-package"),
        ("--target=.", "example-package"),
        ("--python", "python3", "example-package"),
        ("--", "example-package"),
        ("--no-index", "example-package"),
        ("--upgrade", "example-package"),
        ("-r", "requirements.txt"),
        ("-c", "constraints.txt"),
        ("-e", "."),
        ("./example-package",),
        ("/example-package",),
        ("C:\\example-package",),
        ("\\\\example.invalid\\share\\a.whl",),
        ("file:///tmp/example-package.whl",),
        ("example-package.whl",),
        ("git+https://example.invalid/repo",),
        ("example-package @ https://example.invalid",),
        ("example-package[extra]",),
        ("example-package;python_version>='3'",),
        ("example-package\nother-package",),
        ("$(touch executed)",),
    ],
)
def test_installer_refuses_nonlocal_or_unsupported_requests(desk, command, arguments):
    result = desk.run(*command, *arguments)
    assert result.returncode == 1
    assert result.stdout == b""
    assert result.stderr.decode().strip() == REFUSAL
    assert not (desk.root.parent / "executed").exists()


@pytest.mark.parametrize(
    "args",
    [
        ("pip",),
        ("pip", "--version"),
        ("pip", "list"),
        ("uv", "pip"),
        ("uv", "sync"),
        ("uv", "install"),
        ("uv", "pip", "uninstall", "example-package"),
    ],
)
def test_installer_refuses_other_operations(desk, args):
    result = desk.run(*args)
    assert (result.returncode, result.stderr.decode().strip()) == (1, REFUSAL)


def test_installer_does_not_read_working_directory_user_site_or_pythonpath(desk):
    outside = desk.root.parent
    _distribution(outside, "Untrusted", "1")
    (outside / "sitecustomize.py").write_text("raise RuntimeError('loaded work file')\n")
    (outside / "packaging.py").write_text("raise RuntimeError('loaded work file')\n")
    (outside / "arbitrary.pth").write_text("import sys; sys.exit(99)\n")
    desk.env.update(
        PYTHONPATH=str(outside),
        PYTHONUSERBASE=str(outside),
        PYTHONHOME=str(outside),
        PIP_CONFIG_FILE=str(outside / "pip.conf"),
        PIP_INDEX_URL="https://example.invalid",
    )
    assert desk.run("pip", "install", "example-package").returncode == 0
    assert desk.run("uv", "pip", "install", "untrusted").stderr.decode().strip() == REFUSAL


def test_node_pack_runs_node_and_bundled_npx_but_never_npm(desk):
    node = desk.root / "node"
    modules = node / "node_modules"
    package = modules / "@example" / "tool"
    package.mkdir(parents=True)
    (package / "package.json").write_text(
        json.dumps(
            {
                "name": "@example/tool",
                "version": "1.2.3",
                "bin": {"tool": "program.js"},
                "scripts": {"postinstall": "touch executed"},
            }
        )
    )
    script = package / "program.js"
    script.touch()
    _executable(
        node / "bin" / "node",
        f"#!{sys.executable}\nimport json, os, sys\n"
        "print(json.dumps([os.environ['NODE_PATH'], *sys.argv[1:]]))\n",
    )
    desk.env["NODE_PATH"] = str(desk.root.parent / "outside")
    assert json.loads(desk.run("node", "script.js", "a b").stdout) == [
        str(modules),
        "script.js",
        "a b",
    ]
    assert json.loads(desk.run("npx", "@example/tool", "argument").stdout) == [
        str(modules),
        str(script),
        "argument",
    ]
    assert desk.run("npm", "install", "@example/tool@1.2.3").stdout == b"up to date\n"
    for args in (
        ("npm", "install", "@example/tool@2.0"),
        ("npm", "install", "--prefix", ".", "@example/tool"),
        ("npm", "install", "../outside"),
        ("npm", "install", "https://example.invalid/anything"),
        ("npm", "ci"),
        ("npx", "--package", "@example/tool"),
        ("npx", "missing"),
    ):
        result = desk.run(*args)
        assert (result.returncode, result.stderr.decode().strip()) == (1, REFUSAL)
    assert not (desk.root.parent / "executed").exists()


def test_missing_node_pack_never_uses_host_node(desk):
    desk.host_tool("node", "raise SystemExit(17)")
    assert desk.run("node", "-v").returncode == 127
    assert desk.run("npx", "missing").returncode == 127
    assert desk.run("npm", "install", "missing").stderr.decode().strip() == REFUSAL


MEMORY_PROBE = "import resource; print(resource.getrlimit(resource.RLIMIT_AS)[0])"


@pytest.mark.skipif(sys.platform != "linux", reason="asserts Linux process limits")
def test_python_aliases_client_default_configured_and_invocation_caps(desk):
    no_cap = desk.run("python", "-c", MEMORY_PROBE)
    assert no_cap.returncode == 0, no_cap.stderr
    (desk.root / "memory-cap").write_text("512MiB\n")
    assert int(desk.run("python3", "-c", MEMORY_PROBE).stdout) == 512 * 1024**2
    assert int(desk.run("python", "--memory-cap", "128M", "-c", MEMORY_PROBE).stdout) == (
        128 * 1024**2
    )
    assert desk.run("python3", "--memory-cap=0", "-c", MEMORY_PROBE).returncode == 1
    assert desk.run("python3", "--memory-cap", "-c", MEMORY_PROBE).returncode == 1
    assert desk.run("python3", "-c", "raise SystemExit(37)").returncode == 37


@pytest.mark.skipif(sys.platform != "linux", reason="asserts Linux node detection and limits")
def test_python_linux_node_default_cannot_be_raised(desk):
    marker = Path(desk.env["HOME"]) / ".config" / "dreamference" / "node-id"
    marker.parent.mkdir(parents=True)
    marker.touch()
    assert int(desk.run("python3", "-c", MEMORY_PROBE).stdout) == 4 * 1024**3
    assert int(desk.run("python", "--memory-cap=5G", "-c", MEMORY_PROBE).stdout) == 4 * 1024**3
    desk.env["HOME"] = str(desk.root.parent / "alternate-home")
    assert int(desk.run("python3", "-c", MEMORY_PROBE).stdout) == 4 * 1024**3


def test_soffice_missing_exit_and_message(desk):
    result = desk.run("soffice", "--version")
    assert result.returncode == 127
    assert result.stderr.decode().strip() == (
        "LibreOffice is not installed. Ask the user to run `ragon desk setup --office`."
    )


def test_soffice_uses_private_profile_and_forwards_status(desk):
    desk.host_tool(
        "soffice",
        """\
        import json, os, pathlib, resource, sys
        path = pathlib.Path(os.environ["TMPDIR"])
        assert (path / "profile" / "user" / "registrymodifications.xcu").is_file()
        print(json.dumps([str(path), resource.getrlimit(resource.RLIMIT_AS)[0], *sys.argv[1:]]))
        raise SystemExit(23)
        """,
    )
    profiles = set()
    for _ in range(2):
        result = desk.run("soffice", "-env:UserInstallation=file:///outside", "--convert-to", "pdf")
        assert result.returncode == 23, result.stderr
        directory, cap, profile, *argv = json.loads(result.stdout)
        assert profile == f"-env:UserInstallation={(Path(directory) / 'profile').as_uri()}"
        assert argv == ["--headless", "--convert-to", "pdf"]
        if sys.platform == "linux":
            assert cap == 1024**3
        assert not Path(directory).exists()
        profiles.add(profile)
    assert len(profiles) == 2


@pytest.mark.parametrize("name", ["pdftoppm", "pdftocairo", "pdfinfo", "pdftotext"])
def test_installed_poppler_wins_and_forwards_argv_and_status(desk, name):
    desk.host_tool(name, "import json, sys\nprint(json.dumps(sys.argv[1:]))\nraise SystemExit(41)")
    result = desk.run(name, "-flag", "file with spaces.pdf")
    assert result.returncode == 41, result.stderr
    assert json.loads(result.stdout) == ["-flag", "file with spaces.pdf"]


def test_pdf_and_office_share_conversion_lock(desk):
    fake = """\
        from pathlib import Path
        import time
        lock_probe = Path("conversion-in-progress")
        lock_probe.mkdir()
        try:
            time.sleep(0.15)
        finally:
            lock_probe.rmdir()
        """
    desk.host_tool("soffice", fake)
    desk.host_tool("pdftoppm", fake)
    with ThreadPoolExecutor(2) as pool:
        results = list(pool.map(desk.run, ["soffice", "pdftoppm"]))
    assert all(result.returncode == 0 for result in results), [res.stderr for res in results]
    assert (desk.root / ".conversion.lock").is_file()


@pytest.fixture
def sample_pdf(desk):
    pytest.importorskip("pypdfium2", reason="desk PDFium is absent from the test venv")
    pytest.importorskip("pdfplumber", reason="desk pdfplumber is absent from the test venv")
    canvas = pytest.importorskip("reportlab.pdfgen.canvas", reason="PDF fixture needs reportlab")
    pdf = desk.root.parent / "two pages.pdf"
    produced = canvas.Canvas(str(pdf), pagesize=(200, 120), cropBox=(20, 10, 180, 110))
    produced.setTitle("Example report")
    produced.drawString(40, 60, "First desk page")
    produced.textAnnotation("Example annotation", Rect=(65, 20, 105, 50))
    produced.showPage()
    produced.drawString(40, 60, "Second desk page")
    produced.save()
    return pdf


def _image_info(path):
    image = pytest.importorskip("PIL.Image")
    with image.open(path) as rendered:
        return rendered.size, rendered.mode, rendered.format


def test_pdf_raster_formats_pages_cropbox_resolution_password_and_annotations(desk, sample_pdf):
    prefix = desk.root.parent / "page"
    result = desk.run(
        "pdftoppm",
        "-r",
        "72",
        "-f",
        "2",
        "-l",
        "2",
        "-png",
        "-cropbox",
        str(sample_pdf),
        str(prefix),
    )
    assert result.returncode == 0, result.stderr
    assert _image_info(prefix.with_name("page-2.png")) == ((160, 100), "RGB", "PNG")
    assert not prefix.with_name("page-1.png").exists()
    for flag, extension in (("-jpeg", "jpg"), ("-tiff", "tif")):
        result = desk.run(
            "pdftocairo",
            flag,
            "-singlefile",
            "-gray",
            "-hide-annotations",
            "-cropbox",
            "-scale-to",
            "60",
            "-upw",
            "",
            str(sample_pdf),
            str(prefix),
        )
        assert result.returncode == 0, result.stderr
        assert _image_info(prefix.with_suffix(f".{extension}"))[:2] == ((60, 38), "L")
    for args, expected in [
        (("-scale-to-x", "100", "-scale-to-y", "-1"), (100, 60)),
        (("-scale-to-x", "-1", "-scale-to-y", "60"), (100, 60)),
        (("-scale-to-x", "100", "-scale-to-y", "100"), (100, 100)),
        (("-scale-to", "52"), (52, 32)),
        (("-scale-to-x", "52", "-scale-to-y", "-1"), (52, 32)),
    ]:
        result = desk.run("pdftoppm", "-png", "-singlefile", *args, str(sample_pdf), str(prefix))
        assert result.returncode == 0, result.stderr
        assert _image_info(prefix.with_suffix(".png"))[0] == expected


def test_pdf_info_and_text_layout_and_page_range(desk, sample_pdf):
    result = desk.run("pdfinfo", "-upw", "", str(sample_pdf))
    assert result.returncode == 0, result.stderr
    fields = dict(line.split(":", 1) for line in result.stdout.decode().splitlines())
    assert fields["Pages"].strip() == "2"
    assert fields["Title"].strip() == "Example report"
    assert {"File size", "Page size", "PDF version"} <= fields.keys()
    selected = desk.run("pdfinfo", "-f", "2", "-l", "2", str(sample_pdf))
    assert selected.returncode == 0, selected.stderr
    assert b"Page    2 size:" in selected.stdout
    assert b"Page    1 size:" not in selected.stdout
    result = desk.run("pdftotext", "-layout", "-f", "2", "-l", "2", str(sample_pdf), "-")
    assert result.returncode == 0, result.stderr
    assert b"Second desk page" in result.stdout
    assert b"First desk page" not in result.stdout
    assert result.stdout.endswith(b"\f")


def test_pdf2image_calls_both_rasterizers_and_pdfinfo(desk, sample_pdf, monkeypatch):
    pdf2image = pytest.importorskip("pdf2image", reason="pdf2image is absent from the test venv")
    monkeypatch.setenv("PATH", desk.env["PATH"])
    monkeypatch.setenv("XDG_RUNTIME_DIR", desk.env["XDG_RUNTIME_DIR"])
    env_bin = str(desk.root / "bin")
    for cairo in (False, True):
        images = pdf2image.convert_from_path(
            sample_pdf,
            poppler_path=env_bin,
            fmt="png",
            dpi=72,
            first_page=2,
            last_page=2,
            use_pdftocairo=cairo,
        )
        assert len(images) == 1
        assert images[0].size == (200, 120)
        images[0].close()


@pytest.mark.parametrize(
    "arguments",
    [
        ("--accept=socket,host=example.invalid,port=1234",),
        ("--outdir", "https://example.invalid"),
        ("https://example.invalid/document.docx",),
        ("//example.invalid/share/document.docx",),
        ("--convert-to",),
    ],
)
def test_soffice_rejects_non_conversion_arguments(desk, arguments):
    desk.host_tool("soffice", "raise SystemExit(29)")
    result = desk.run("soffice", *arguments)
    assert result.returncode == 1
    assert b"LibreOffice" in result.stderr


def test_pdf_fallback_uses_password_for_encrypted_pdf(desk, sample_pdf):
    canvas = pytest.importorskip("reportlab.pdfgen.canvas")
    pdfencrypt = pytest.importorskip("reportlab.lib.pdfencrypt")
    output = sample_pdf.with_name("encrypted.pdf")
    document = canvas.Canvas(
        str(output), encrypt=pdfencrypt.StandardEncryption("test-password", strength=128)
    )
    document.drawString(40, 60, "Protected content")
    document.save()
    assert desk.run("pdfinfo", str(output)).returncode != 0
    assert desk.run("pdftotext", str(output), "-").returncode != 0
    assert b"Pages:" in desk.run("pdfinfo", "-upw", "test-password", str(output)).stdout
    rendered = desk.run("pdftoppm", "-upw", "test-password", "-png", "-singlefile", str(output))
    assert rendered.stdout.startswith(b"\x89PNG"), rendered.stderr
    extracted = desk.run("pdftotext", "-upw", "test-password", str(output), "-")
    assert b"Protected content" in extracted.stdout, extracted.stderr


def test_pdf_fallback_protects_input_when_output_is_the_same_file(desk, sample_pdf):
    original = sample_pdf.read_bytes()
    alias = sample_pdf.with_suffix(".txt")
    alias.hardlink_to(sample_pdf)
    result = desk.run("pdftotext", str(sample_pdf), str(alias))
    assert result.returncode == 1
    assert b"same file" in result.stderr
    assert sample_pdf.read_bytes() == original


def test_conversion_timeout_kills_worker_and_returns_124(desk, monkeypatch, capsys):
    convert = runpy.run_path(str(BIN / "desk_limits.py"))["run_conversion"]
    monkeypatch.setitem(convert.__globals__, "CONVERSION_SECONDS", 1)
    command = [sys.executable, "-c", "import time; time.sleep(20)"]
    assert convert(command, desk.env) == 124
    assert "exceeded" in capsys.readouterr().err


@pytest.mark.parametrize("command", ["pdftoppm", "pdftocairo"])
def test_pdf_fallback_defaults_to_inherited_media_box(desk, sample_pdf, command):
    # The leaf gives PDFium a crop rectangle. The media rectangle lives on its parent.
    objects = (
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Count 1 /Kids [3 0 R] /MediaBox [-100 -200 1500 1800] >>",
        b"<< /Type /Page /Parent 2 0 R /CropBox [0 0 160 100] >>",
    )
    document = bytearray(b"%PDF-1.4\n")
    offsets = []
    for index, obj in enumerate(objects, 1):
        offsets.append(len(document))
        document.extend(f"{index} 0 obj\n".encode() + obj + b"\nendobj\n")
    xref = len(document)
    document.extend(b"xref\n0 4\n0000000000 65535 f \n")
    for offset in offsets:
        document.extend(f"{offset:010d} 00000 n \n".encode())
    document.extend(f"trailer << /Size 4 /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n".encode())
    sample_pdf.write_bytes(document)

    prefix = sample_pdf.with_name("render")
    for extra, expected in (([], (160, 200)), (["-cropbox"], (16, 10))):
        result = desk.run(
            command,
            "-png",
            "-singlefile",
            "-r",
            "7.2",
            *extra,
            str(sample_pdf),
            str(prefix),
        )
        assert result.returncode == 0, result.stderr
        assert _image_info(prefix.with_suffix(".png"))[0] == expected


@pytest.mark.parametrize(
    "command",
    [
        ("python3", "-m", "pip"),
        ("python", "-mpip"),
        ("python3", "-IW", "ignore", "-Xdev", "-uBm", "pip"),
        ("python", "--memory-cap", "512M", "--check-hash-based-pycs", "never", "-m", "pip"),
        ("python", "-m", "pip.__main__"),
    ],
)
def test_python_module_pip_uses_offline_metadata_check(desk, command):
    desk.env["DESK_TEST_NO_RAW_PIP"] = "1"
    result = desk.run(*command, "install", "example-package")
    assert result.returncode == 0, result.stderr
    assert b"Requirement already satisfied" in result.stdout
    result = desk.run(*command, "install", "-i", "https://example.invalid", "example-package")
    assert (result.returncode, result.stderr.decode().strip()) == (1, REFUSAL)


def test_python_installer_modules_are_refused_and_script_arguments_pass_through(desk):
    desk.env["DESK_TEST_NO_RAW_PIP"] = "1"
    result = desk.run("python3", "-m", "ensurepip")
    assert (result.returncode, result.stderr.decode().strip()) == (1, REFUSAL)
    result = desk.run("python3", "-m", "pip", "--version")
    assert (result.returncode, result.stderr.decode().strip()) == (1, REFUSAL)
    desk.env.pop("DESK_TEST_NO_RAW_PIP")
    result = desk.run("python3", "-c", "import sys; print(sys.argv[1:])", "-m", "pip")
    assert result.stdout == b"['-m', 'pip']\n"


@pytest.mark.parametrize(
    ("platform", "rlimit_error"),
    [
        (None, "current limit exceeds maximum limit"),
        ("darwin", "current limit exceeds maximum limit"),
        ("darwin", "unexpected"),
    ],
)
def test_rlimit_value_error_and_darwin_skip_keep_tools_working(desk, platform, rlimit_error):
    for tool in ("soffice", "pdfinfo", "pdftotext", "pdftoppm", "pdftocairo"):
        desk.host_tool(tool, f"print({tool!r})")
    if platform is not None:
        desk.env["DESK_TEST_PLATFORM"] = platform
    desk.env["DESK_TEST_RLIMIT_ERROR"] = rlimit_error
    for tool in ("soffice", "pdfinfo", "pdftotext", "pdftoppm", "pdftocairo"):
        result = desk.run(tool, "--version")
        assert result.returncode == 0, (tool, result.stderr)
        assert result.stdout.decode().strip() == tool
    capped = desk.run("python3", "--memory-cap", "1G", "-c", "print('capped-ok')")
    assert (capped.returncode, capped.stdout) == (0, b"capped-ok\n"), capped.stderr
    (desk.root / "memory-cap").write_text("512M\n", encoding="ascii")
    configured = desk.run("python3", "-c", "print('configured-ok')")
    assert (configured.returncode, configured.stdout) == (0, b"configured-ok\n"), configured.stderr


def test_conversion_lock_opens_read_only_bundle_lock_file(desk):
    desk.host_tool("soffice", "print('office-ok')")
    desk.host_tool("pdfinfo", "print('pdf-ok')")
    lock_path = desk.root / ".conversion.lock"
    lock_path.chmod(0o444)
    desk.root.chmod(0o555)
    try:
        office = desk.run("soffice", "--version")
        pdf = desk.run("pdfinfo", "doc.pdf")
    finally:
        desk.root.chmod(0o755)
        lock_path.chmod(0o644)
    assert (office.returncode, office.stdout) == (0, b"office-ok\n"), office.stderr
    assert (pdf.returncode, pdf.stdout) == (0, b"pdf-ok\n"), pdf.stderr


def _pid_alive(pid: int) -> bool:
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return False
    except PermissionError:
        return True
    return True


def test_killed_caller_group_terminates_conversion_cleans_profile_and_frees_lock(desk, tmp_path):
    def acquire_released_lock(lock_handle, deadline):
        # The supervisor can hold the lock until it exits after removing the profile.
        while True:
            try:
                fcntl.flock(lock_handle, fcntl.LOCK_EX | fcntl.LOCK_NB)
                return
            except BlockingIOError:
                if time.monotonic() >= deadline:
                    raise
                time.sleep(0.02)

    ready = tmp_path / "ready.json"
    desk.host_tool(
        "soffice",
        f"""\
        import json, os, pathlib, subprocess, sys, time
        helper = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(60)"])
        payload = {{
            "pid": os.getpid(),
            "helper_pid": helper.pid,
            "tmpdir": os.environ["TMPDIR"],
        }}
        staging = pathlib.Path({str(ready.with_suffix(".tmp"))!r})
        staging.write_text(json.dumps(payload), encoding="utf-8")
        staging.replace({str(ready)!r})
        time.sleep(60)
        """,
    )
    caller = subprocess.Popen(
        [str(desk.root / "bin" / "soffice"), "--version"],
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        env=desk.env,
        cwd=desk.root.parent,
        start_new_session=True,
    )
    recorded_pids: list[int] = []
    profile_dir: Path | None = None
    try:
        deadline = time.monotonic() + 5
        while not ready.is_file():
            assert time.monotonic() < deadline, "fake soffice never started"
            time.sleep(0.02)
        info = json.loads(ready.read_text(encoding="utf-8"))
        recorded_pids = [int(info["pid"]), int(info["helper_pid"])]
        profile_dir = Path(info["tmpdir"])
        assert all(_pid_alive(pid) for pid in recorded_pids)
        assert profile_dir.is_dir()
        with (
            (desk.root / ".conversion.lock").open("rb") as lock_handle,
            pytest.raises(BlockingIOError),
        ):
            fcntl.flock(lock_handle, fcntl.LOCK_EX | fcntl.LOCK_NB)

        os.killpg(caller.pid, signal.SIGKILL)
        caller.wait(timeout=5)

        cleanup_deadline = time.monotonic() + 3
        while time.monotonic() < cleanup_deadline:
            if not any(_pid_alive(pid) for pid in recorded_pids) and not profile_dir.exists():
                break
            time.sleep(0.02)

        assert not any(_pid_alive(pid) for pid in recorded_pids), recorded_pids
        assert not profile_dir.exists()
        with (desk.root / ".conversion.lock").open("rb") as lock_handle:
            acquire_released_lock(lock_handle, cleanup_deadline)
            fcntl.flock(lock_handle, fcntl.LOCK_UN)
    finally:
        with contextlib.suppress(ProcessLookupError, PermissionError):
            os.killpg(caller.pid, signal.SIGKILL)
        with contextlib.suppress(subprocess.TimeoutExpired):
            caller.wait(timeout=2)
        for pid in recorded_pids:
            with contextlib.suppress(ProcessLookupError, PermissionError):
                os.kill(pid, signal.SIGKILL)
        if profile_dir is not None:
            shutil.rmtree(profile_dir, ignore_errors=True)

    desk.host_tool("soffice", "print('next-ok')")
    after = desk.run("soffice", "--version")
    assert (after.returncode, after.stdout) == (0, b"next-ok\n"), after.stderr


def test_scope_for_adds_runtime_bound_only_when_requested(monkeypatch, tmp_path):
    scope_for = runpy.run_path(str(BIN / "desk_limits.py"))["scope_for"]
    runtime_dir = tmp_path / "run"
    runtime_dir.mkdir()
    probed: list[list[str]] = []

    def fake_run(cmd, **_kwargs):
        probed.append(list(cmd))
        return subprocess.CompletedProcess(cmd, 0)

    monkeypatch.setattr(sys, "platform", "linux")
    monkeypatch.setenv("XDG_RUNTIME_DIR", str(runtime_dir))
    monkeypatch.setattr(Path, "is_socket", lambda path: path == runtime_dir / "bus")
    monkeypatch.setattr(
        os, "access", lambda path, _mode: Path(path) == Path("/usr/bin/systemd-run")
    )
    monkeypatch.setattr(subprocess, "run", fake_run)

    unbounded = scope_for(1024**3)
    bounded = scope_for(1024**3, 60)

    assert "--property=MemoryMax=1073741824" in unbounded
    assert not any(arg.startswith("--property=RuntimeMaxSec=") for arg in unbounded)
    assert "--property=MemoryMax=1073741824" in bounded
    assert "--property=RuntimeMaxSec=60s" in bounded
    assert len(probed) == 2
