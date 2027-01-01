"""Exercise the desk commands in a temporary bundle with a fake host PATH."""

import base64
import contextlib

try:  # POSIX only; the tests that lock a file are skipped on Windows (tests/conftest.py)
    import fcntl
except ImportError:
    fcntl = None
import io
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
from types import ModuleType

import pytest

BIN = Path(__file__).resolve().parents[1] / "ragon-rs" / "desk-env" / "bin"
REFUSAL = (
    "This package is not part of Ragon's desk tools. "
    "Ask the user to run `ragon desk add <package>`."
)
WORK_REPORT_PREFIX = "RAGON_DESK_WORK_REPORT:"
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

    def installed_tool(self, name: str, source: str) -> Path:
        target = Path(self.env["HOME"]) / ".local/share/dreamference/ragon/bin" / name
        _executable(target, f"#!{sys.executable}\n" + textwrap.dedent(source))
        return target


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


@pytest.mark.xfail(
    strict=True,
    raises=subprocess.TimeoutExpired,
    reason="bug #5213: the Desk fixture can exhaust its watchdog during startup",
)
def test_desk_fixture_allows_slow_startup(desk, charge_child_startup):
    command = str(desk.root / "bin" / "pip")
    charge_child_startup(10, lambda args: args[0] == command)

    result = desk.run("pip", "install", "example-package")

    assert result.returncode == 0, result.stderr


def test_installer_does_not_read_working_directory_user_site_or_pythonpath(desk):
    outside = desk.root.parent
    _distribution(outside, "Untrusted", "1")
    (outside / "sitecustomize.py").write_text(
        "raise RuntimeError('loaded work file')\n", encoding="utf-8"
    )
    (outside / "packaging.py").write_text(
        "raise RuntimeError('loaded work file')\n", encoding="utf-8"
    )
    (outside / "arbitrary.pth").write_text("import sys; sys.exit(99)\n", encoding="utf-8")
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
        ),
        encoding="utf-8",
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
    (desk.root / "memory-cap").write_text("512MiB\n", encoding="utf-8")
    assert int(desk.run("python3", "-c", MEMORY_PROBE).stdout) == 512 * 1024**2
    assert int(desk.run("python", "--memory-cap", "128M", "-c", MEMORY_PROBE).stdout) == (
        128 * 1024**2
    )
    assert desk.run("python3", "--memory-cap=0", "-c", MEMORY_PROBE).returncode == 1
    assert desk.run("python3", "--memory-cap", "-c", MEMORY_PROBE).returncode == 1
    assert desk.run("python3", "-c", "raise SystemExit(37)").returncode == 37


def test_an_explicit_cap_on_macos_is_refused_or_announced(desk):
    desk.env["DESK_TEST_PLATFORM"] = "darwin"
    for flag in (["--memory-cap", "100M"], ["--memory-cap=100M"]):
        result = desk.run("python3", *flag, "-c", "print('ran')")
        assert b"macOS cannot enforce" in result.stderr, result.stderr
    plain = desk.run("python3", "-c", "print('ran')")
    assert plain.returncode == 0, plain.stderr
    assert b"macOS cannot enforce" not in plain.stderr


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


@pytest.mark.parametrize(
    ("platform", "layout"),
    [
        ("darwin", "desk/office/LibreOffice.app/Contents/MacOS/soffice"),
        ("win32", "desk/office/program/soffice.exe"),
        ("win32", "LocalAppData/Programs/LibreOffice/program/soffice.exe"),
    ],
)
@pytest.mark.parametrize(
    "config",
    [
        None,
        "[features]\ndesk_office = false\n",
        '[features]\ndesk_office = "true"\n',
        "[features]\ndesk_office = true\n[",
        "[features]\ndesk_office = true\n",
    ],
)
def test_soffice_discovers_opt_in_layouts(desk, monkeypatch, platform, layout, config):
    monkeypatch.setattr(sys, "path", sys.path.copy())
    namespace = runpy.run_path(str(desk.root / "bin" / "desk_tool.py"))
    office_command = namespace["office_command"]
    monkeypatch.setitem(office_command.__globals__, "WINDOWS", platform == "win32")
    monkeypatch.setattr(sys, "platform", platform)
    monkeypatch.setenv("HOME", desk.env["HOME"])
    monkeypatch.setenv("PATH", str(desk.native))
    monkeypatch.setenv("LOCALAPPDATA", str(desk.root.parent / "LocalAppData"))
    monkeypatch.delenv("ProgramFiles", raising=False)
    monkeypatch.delenv("ProgramFiles(x86)", raising=False)
    is_file = Path.is_file
    monkeypatch.setattr(
        Path, "is_file", lambda path: not path.is_relative_to("/Applications") and is_file(path)
    )

    if config is not None:
        (desk.root.parent / "config.toml").write_text(config, encoding="utf-8")
    program = desk.root.parent / layout
    program.mkdir(parents=True)
    assert office_command() is None
    program.rmdir()
    _executable(program, "")
    expected = program if config == "[features]\ndesk_office = true\n" else None
    assert office_command() == expected


@pytest.mark.parametrize(("windows", "expected"), [(True, "profile"), (False, "shell-home")])
def test_ragon_docs_is_looked_for_in_the_launchers_home(desk, monkeypatch, windows, expected):
    """On Windows the profile folder counts, whatever HOME a shell set (#2623)."""
    namespace = runpy.run_path(str(desk.root / "bin" / "desk_tool.py"))
    monkeypatch.setitem(namespace["docs_command"].__globals__, "WINDOWS", windows)
    monkeypatch.delenv("RAGON_DOCS_BIN", raising=False)
    homes = {"HOME": "shell-home", "USERPROFILE": "profile"}
    for variable, folder in homes.items():
        home = desk.root.parent / folder
        program = (
            home / ".local/share/dreamference/ragon/bin" / f"ragon-docs{'.exe' if windows else ''}"
        )
        program.parent.mkdir(parents=True)
        program.write_text("")
        program.chmod(0o755)
        monkeypatch.setenv(variable, str(home))
    found = namespace["docs_command"]()
    assert found is not None
    assert found.is_relative_to(desk.root.parent / expected)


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


@pytest.mark.parametrize("named", [True, False])
def test_pdftotext_bad_range_keeps_the_existing_output(desk, sample_pdf, named):
    existing = sample_pdf.parent / "out.txt" if named else sample_pdf.with_suffix(".txt")
    existing.write_bytes(b"earlier text")
    args = [str(sample_pdf), str(existing)] if named else [str(sample_pdf)]
    result = desk.run("pdftotext", "-f", "3", *args)
    assert result.returncode != 0
    assert b"Invalid page range." in result.stderr
    assert existing.read_bytes() == b"earlier text"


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


@pytest.mark.parametrize("filename", ["Q1:Budget.xlsx", "-draft.docx"])
def test_soffice_accepts_local_operands_with_colon_and_leading_dash(desk, filename):
    (desk.root.parent / filename).write_bytes(b"fixture")
    desk.host_tool(
        "soffice",
        """
        import pathlib, sys
        print(pathlib.Path(sys.argv[-1]).read_text())
        """,
    )
    result = desk.run("soffice", "--headless", "--convert-to", "pdf", filename)
    assert result.returncode == 0, result.stderr
    assert result.stdout == b"fixture\n"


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
    ("command", "platform"),
    [
        (("python3", "-m", "pip"), None),
        (("python", "-mpip"), None),
        (("python3", "-IW", "ignore", "-Xdev", "-uBm", "pip"), None),
        (("python", "--memory-cap", "512M", "--check-hash-based-pycs", "never", "-m", "pip"), None),
        (("python", "-m", "pip.__main__"), None),
        pytest.param(
            ("python", "--memory-cap", "512M", "--check-hash-based-pycs", "never", "-m", "pip"),
            "darwin",
            id="macos-capped",
        ),
    ],
)
def test_python_module_pip_uses_offline_metadata_check(desk, command, platform):
    if platform:
        desk.env["DESK_TEST_PLATFORM"] = platform
    desk.env["DESK_TEST_NO_RAW_PIP"] = "1"
    result = desk.run(*command, "install", "example-package")
    assert result.returncode == 0, result.stderr
    assert b"Requirement already satisfied" in result.stdout
    result = desk.run(*command, "install", "-i", "https://example.invalid", "example-package")
    expected = REFUSAL
    if (platform or sys.platform) == "darwin" and "--memory-cap" in command:
        expected = (
            "python: macOS cannot enforce a memory cap; running without a limit.\n" + expected
        )
    assert (result.returncode, result.stderr.decode().strip()) == (1, expected)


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


def _check(desk: Desk, file: Path):
    return subprocess.run(
        [
            str(desk.root / "python" / "bin" / "python3"),
            "-I",
            "-S",
            "-B",
            str(desk.root / "bin" / "desk_tool.py"),
            "check",
            str(file),
        ],
        env=desk.env,
        cwd=desk.root.parent,
        text=True,
        capture_output=True,
        timeout=30,
        check=False,
    )


def test_desk_check_rejects_an_unreadable_file_before_calling_other_tools(desk):
    import docx  # noqa: F401

    bad = desk.root.parent / "broken.docx"
    bad.write_text("invalid", encoding="utf-8")
    desk.host_tool("soffice", "raise AssertionError('conversion ran on a file that cannot open')")
    result = _check(desk, bad)
    assert result.returncode == 2, result.stderr
    assert result.stdout.splitlines()[0].startswith("Could not open broken.docx:")
    assert not (desk.root.parent / "tmp").exists()


def test_desk_check_word_text_only_checks_headings_placeholders_and_images(desk):
    import docx
    from docx import oxml as ox
    from docx.enum.style import WD_STYLE_TYPE

    word = docx.Document()
    word.add_heading("Heading", 1)
    # Derived paragraph style with pPr == None must still inherit outlineLvl from Heading 3.
    derived = word.styles.add_style("DerivedHeading", WD_STYLE_TYPE.PARAGRAPH)
    derived.base_style = word.styles["Heading 3"]
    assert derived.element.pPr is None
    word.add_paragraph("Skipped via derived style", style=derived)
    # Cyclic w:basedOn chain must terminate cleanly instead of looping until supervisor timeout.
    cycle_a = word.styles.add_style("CycleA", WD_STYLE_TYPE.PARAGRAPH)
    cycle_b = word.styles.add_style("CycleB", WD_STYLE_TYPE.PARAGRAPH)
    cycle_a.base_style = cycle_b
    cycle_b.base_style = cycle_a
    word.add_paragraph("Body in cyclic style", style=cycle_a)
    word.add_paragraph("Hello {{recipient}} and [NAME]. See [reference].")
    word.add_paragraph()._p.append(
        ox.parse_xml('<a:blip xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"/>')
    )
    path = desk.root.parent / "letter.docx"
    word.save(path)
    result = _check(desk, path)
    assert result.returncode == 1, result.stdout + result.stderr
    assert result.stdout.splitlines()[0] == "Looked at as text only: LibreOffice is not installed"
    assert "Heading level 3 follows level 1 in paragraph 2." in result.stdout
    assert "Placeholder '{{recipient}}'" in result.stdout
    assert "Placeholder '[NAME]'" in result.stdout
    assert "Placeholder '[reference]'" not in result.stdout
    assert "was not embedded" in result.stdout
    assert "View each image" not in result.stdout


def test_desk_check_word_body_outline_overrides_heading_inheritance(desk):
    import docx
    from docx.enum.style import WD_STYLE_TYPE
    from docx.oxml import OxmlElement
    from docx.oxml.ns import qn

    word = docx.Document()
    paragraph = word.add_paragraph("Direct body override", style="Heading 3")
    body_style = word.styles.add_style("BodyOverride", WD_STYLE_TYPE.PARAGRAPH)
    body_style.base_style = word.styles["Heading 3"]
    derived = word.styles.add_style("DerivedBody", WD_STYLE_TYPE.PARAGRAPH)
    derived.base_style = body_style
    word.add_paragraph("Inherited body override", style=derived)
    for properties in (paragraph._p.get_or_add_pPr(), body_style.element.get_or_add_pPr()):
        outline = OxmlElement("w:outlineLvl")
        outline.set(qn("w:val"), "9")
        properties.append(outline)

    path = desk.root.parent / "body.docx"
    word.save(path)
    result = _check(desk, path)
    assert result.returncode == 0, result.stdout + result.stderr
    assert "Heading level" not in result.stdout


def _office_output(desk, **outputs):
    """Stand in for LibreOffice while exercising the same conversion profile and dispatcher."""
    desk.host_tool(
        "soffice",
        f"""
        import os, pathlib, shutil, sys
        assert os.environ["MAX_CONCURRENCY"] == "1"
        args = sys.argv[1:]
        source = pathlib.Path(args[-1])
        output = pathlib.Path(args[args.index("--outdir") + 1])
        fmt = args[args.index("--convert-to") + 1].split(":", 1)[0]
        if fmt == "xlsx":
            import urllib.parse
            profile = urllib.parse.urlparse(args[0].split("=", 1)[1])
            config = pathlib.Path(urllib.parse.unquote(profile.path)) / "user/registrymodifications.xcu"
            assert "OOXMLRecalcMode" in config.read_text(encoding="utf-8")
        shutil.copyfile({{fmt: path for fmt, path in {outputs!r}.items()}}[fmt], output / (source.stem + "." + fmt))
        print("conversion chatter")
        """,
    )


def test_desk_check_recalculation_reads_saved_formula_errors_and_printed_overflow(desk):
    import openpyxl
    import pypdfium2  # noqa: F401
    from reportlab.pdfgen import canvas

    path = desk.root.parent / "budget.xlsx"
    book = openpyxl.Workbook()
    book.active["A1"] = "=1/0"
    book.active["A2"] = "1200"
    book.active["A3"] = "=SUM(1+)"
    book.active["A4"] = "00123"
    book.active["A5"] = "9876"
    book.active["A5"].number_format = "@"
    book.save(path)
    before = path.read_bytes()
    updated = desk.root.parent / "recalculated.xlsx"
    book.active["A1"] = "#DIV/0!"
    book.save(updated)
    rendered = desk.root.parent / "printed.pdf"
    pdf = canvas.Canvas(str(rendered))
    pdf.drawString(40, 100, "###")
    pdf.save()
    _office_output(desk, xlsx=str(updated), pdf=str(rendered))
    result = _check(desk, path)
    assert result.returncode == 1, result.stdout + result.stderr
    assert result.stdout.splitlines()[0] == "Opened budget.xlsx."
    assert "1 sheet." in result.stdout
    assert "Formulas recalculated with LibreOffice." in result.stdout
    assert "Sheet!A1 shows #DIV/0!" in result.stdout
    assert "Sheet!A2 stores a number as text." in result.stdout
    assert "Sheet!A4 stores a number as text." not in result.stdout
    assert "Sheet!A5 stores a number as text." not in result.stdout
    assert "Sheet!A3 has invalid formula syntax." in result.stdout
    assert "Printed page 1 shows ###" in result.stdout
    assert "conversion chatter" not in result.stdout
    assert path.read_bytes() == before


def test_desk_check_slides_uses_rendered_text_and_checks_placeholders(desk):
    import pptx
    import pypdfium2  # noqa: F401
    from reportlab.pdfgen import canvas

    deck = pptx.Presentation()
    clean_slide = deck.slides.add_slide(deck.slide_layouts[6])
    box = clean_slide.shapes.add_textbox(254000, 254000, 2540000, 508000)
    box.text = "Visible text"
    overflow = clean_slide.shapes.add_textbox(254000, 1016000, 508000, 508000)
    overflow.text = "Text runs outside"
    deck.slides.add_slide(deck.slide_layouts[0])
    untitled = deck.slides.add_slide(deck.slide_layouts[6])
    footer = untitled.shapes.add_textbox(254000, 5000000, 2540000, 400000)
    footer.text = "Footer only"
    path = desk.root.parent / "slides.pptx"
    deck.save(path)
    rendered = desk.root.parent / "rendered.pdf"
    pdf = canvas.Canvas(str(rendered), pagesize=(720, 540))
    pdf.drawString(25, 505, "Visible text")
    pdf.drawString(25, 456, "Text runs outside")
    pdf.showPage()
    pdf.showPage()
    pdf.drawString(25, 125, "Footer only")
    pdf.showPage()
    pdf.save()
    _office_output(desk, pdf=str(rendered))
    result = _check(desk, path)
    assert result.returncode == 1, result.stdout + result.stderr
    assert "3 slides." in result.stdout
    assert "Slide 1 has no title" not in result.stdout
    assert "Slide 2 has an empty placeholder" in result.stdout
    assert "Slide 2 has no title" in result.stdout
    assert "Slide 3 has no title" in result.stdout
    assert f"text in {overflow.name!r} is clipped or extends beyond its box" in result.stdout
    assert f"Slide 1: text in {box.name!r}" not in result.stdout


def test_desk_check_slides_content_placeholder_does_not_supply_title(desk):
    import pptx

    deck = pptx.Presentation()
    slide = deck.slides.add_slide(deck.slide_layouts[1])
    title = slide.shapes.title
    title.element.getparent().remove(title.element)
    slide.placeholders[1].text = "First bullet\nSecond bullet"
    path = desk.root.parent / "untitled.pptx"
    deck.save(path)

    result = _check(desk, path)
    assert result.returncode == 1, result.stdout + result.stderr
    assert "Slide 1 has no title." in result.stdout


def test_desk_check_pdf_caps_text_and_renders_eight_pages_at_80_dpi(desk):
    import pypdf  # noqa: F401
    import pypdfium2  # noqa: F401
    from reportlab.pdfgen import canvas

    path = desk.root.parent / "nine pages.pdf"
    pdf = canvas.Canvas(str(path), pagesize=(144, 72))
    for page in range(9):
        pdf.drawString(12, 24, f"Page {page + 1}")
        pdf.showPage()
    pdf.save()
    desk.host_tool("ragon-docs", "raise AssertionError('PATH ragon-docs must never be called')")
    desk.installed_tool(
        "ragon-docs",
        """
        import json, sys
        assert sys.argv[1] == "extract"
        assert sys.argv[3:] == ["--max-chars", "4000", "--json"]
        print(json.dumps({"pages": [{"page": 1, "text": "é" * 4100}]}))
        """,
    )
    result = _check(desk, path)
    assert result.returncode == 0, result.stdout + result.stderr
    assert "9 pages." in result.stdout
    assert "Text layer: present." in result.stdout
    excerpt = result.stdout.split("Text excerpt\n", 1)[1].split("\n\n", 1)[0]
    assert excerpt.startswith("--- page 1 ---\n")
    assert len(excerpt) == 4000
    images = sorted((desk.root.parent / "tmp/check/nine pages.pdf").glob("run-*/page-*.png"))
    assert [image.name for image in images] == [f"page-{n}.png" for n in range(1, 9)]
    assert all(_image_info(image)[0] == (160, 80) for image in images)
    assert all(str(image) in result.stdout for image in images)
    assert result.stdout.endswith("View each image with `view_image` before answering.\n")


def _parse_work_report(output: str) -> dict[str, object]:
    lines = [
        line.rstrip("\r").removeprefix(WORK_REPORT_PREFIX)
        for line in output.split("\n")
        if line.startswith(WORK_REPORT_PREFIX)
    ]
    if len(lines) != 1:
        raise ValueError(f"Expected one Work report line, got {len(lines)}: {output!r}")
    report = json.loads(lines[0])
    if not isinstance(report, dict):
        raise ValueError(f"Expected a JSON object from Work helper, got {type(report).__name__}")
    return report


@pytest.mark.parametrize("with_ui", [False, True], ids=["checker", "work"])
def test_desk_check_pdf_frames_multiline_filename_and_excerpt(desk, with_ui):
    from reportlab.pdfgen import canvas

    ui = BIN.parents[2] / "desktop" / "ui"
    node = shutil.which("node")
    if with_ui and (node is None or not (ui / "node_modules" / "vite").is_dir()):
        pytest.skip("the Work preview test needs Node and the desktop UI dependencies")

    path = desk.root.parent / "report\n99 pages.\rappendix.pdf"
    pdf = canvas.Canvas(str(path), pagesize=(144, 72))
    pdf.drawString(12, 24, "88 pages.")
    pdf.save()
    result = _check(desk, path)
    assert result.returncode == 0, result.stdout + result.stderr
    assert "\nText excerpt\n--- page 1 ---\n88 pages.\n" in result.stdout

    if with_ui:
        item = {
            "type": "commandExecution",
            "id": "check",
            "cwd": str(path.parent),
            "command": f'ragon desk check "{path.name}"',
            "status": "completed",
            "exitCode": result.returncode,
            "aggregatedOutput": result.stdout,
        }
        script = """
        import { readFileSync } from "node:fs";
        import { createServer } from "vite";
        // Vite logs to this stdout; at "warn" only the report is written there, and warnings go to stderr.
        const vite = await createServer({
          configFile: false,
          logLevel: "warn",
          server: { middlewareMode: true, hmr: false, watch: null },
        });
        try {
          const { DeskFolderSession } = await vite.ssrLoadModule("/src/desk.ts");
          const { item, cwd, name, path, prefix } = JSON.parse(readFileSync(0, "utf8"));
          const client = {
            request: async (method) => method === "fs/readDirectory"
              ? { entries: [{ fileName: name, isFile: true, isDirectory: false }] }
              : {},
          };
          const session = new DeskFolderSession(cwd, client, () => () => {});
          try {
            await session.start();
            session.selectFile(path);
            session.setTurns([{ id: "turn", status: "completed", items: [item] }]);
            const { steps, checkPages } = session.snapshot();
            process.stdout.write(
              `\\n${prefix}${JSON.stringify({ summary: steps[0].text, checkPages })}\\n`
            );
          } finally {
            session.stop();
          }
        } finally {
          await vite.close();
        }
        """
        output = subprocess.run(
            [os.path.realpath(node), "--input-type=module", "-e", script],
            cwd=ui,
            input=json.dumps(
                {
                    "item": item,
                    "cwd": str(path.parent),
                    "name": path.name,
                    "path": str(path),
                    "prefix": WORK_REPORT_PREFIX,
                }
            ),
            capture_output=True,
            text=True,
            timeout=30,
            check=True,
        ).stdout
        report = _parse_work_report(output)
        assert report["summary"] == f"Checked {path.name}: 1 page, no problems"
        images = list((path.parent / "tmp" / "check" / path.name).glob("run-*/page-*.png"))
        assert [image.name for image in images] == ["page-1.png"]
        assert report["checkPages"] == [str(images[0])]
    else:
        header, count, *_ = result.stdout.splitlines()
        assert header == r"Opened report\n99 pages.\rappendix.pdf."
        assert count == "1 page."


def _stage_vite_for_real_desk_ts(tmp_path: Path) -> Path:
    base_uri = (BIN.parents[2] / "desktop" / "ui").as_uri() + "/"
    fake_repo = tmp_path / "ui-fixture"
    vite_dir = fake_repo / "desktop" / "ui" / "node_modules" / "vite"
    vite_dir.mkdir(parents=True)
    (fake_repo / "desktop" / "ui" / "package.json").write_text(
        json.dumps({"type": "module"}),
        encoding="utf-8",
    )
    (vite_dir / "package.json").write_text(
        json.dumps({"name": "vite", "type": "module", "exports": "./index.js"}),
        encoding="utf-8",
    )
    (vite_dir / "loader.mjs").write_text(
        "export async function resolve(specifier, context, nextResolve) {\n"
        "  if (specifier.startsWith('highlight.js/')) {\n"
        "    return {\n"
        "      shortCircuit: true,\n"
        "      url: 'data:text/javascript,export default { registerLanguage() {} }',\n"
        "    };\n"
        "  }\n"
        "  if (\n"
        "    specifier.startsWith('./') &&\n"
        "    !specifier.endsWith('.ts') &&\n"
        "    context.parentURL?.endsWith('.ts')\n"
        "  ) {\n"
        "    return nextResolve(`${specifier}.ts`, context);\n"
        "  }\n"
        "  return nextResolve(specifier, context);\n"
        "}\n",
        encoding="utf-8",
    )
    (vite_dir / "index.js").write_text(
        'import { register } from "node:module";\n'
        'register("./loader.mjs", import.meta.url);\n'
        "export async function createServer() {\n"
        "  return {\n"
        "    ssrLoadModule: (target) =>\n"
        f"      import(new URL(target.replace(/^\\//, ''), {json.dumps(base_uri)}).href),\n"
        "    close: async () => {},\n"
        "  };\n"
        "}\n",
        encoding="utf-8",
    )
    return fake_repo / "ragon-rs" / "desk-env" / "bin"


@pytest.mark.parametrize(
    ("before_stdout", "after_stdout"),
    [
        ("1:23:45 PM [vite] (ssr) page reload src/desk.ts\n", ""),
        ("12:34:56 [vite] (ssr) deps optimized\n", "12:34:57 [vite] server closed\n"),
        ('{"vite":"diagnostic"}\n09:08:07 [vite] partial ', "\n{trailing noise}\n"),
    ],
    ids=["single-digit-hour", "two-digit-hour-and-close", "json-and-partial-line"],
)
def test_desk_check_pdf_frames_work_reads_only_helper_json(
    desk, tmp_path, monkeypatch, before_stdout, after_stdout
):
    if shutil.which("node") is None:
        pytest.skip("the Work preview test needs Node")
    ui = BIN.parents[2] / "desktop" / "ui"
    options = [os.environ["NODE_OPTIONS"]] if "NODE_OPTIONS" in os.environ else []
    if not (ui / "node_modules" / "vite").is_dir():
        monkeypatch.setattr(sys.modules[__name__], "BIN", _stage_vite_for_real_desk_ts(tmp_path))
        options.append("--no-warnings")
        # Node 22 strips types only when asked; 23.6 and later do by themselves.
        probe = [shutil.which("node"), "-p", "Boolean(process.features.typescript)"]
        if subprocess.check_output(probe, text=True).strip() != "true":
            options.append("--experimental-strip-types")
    hook_js = f"process.stdout.write({json.dumps(before_stdout)});"
    if after_stdout:
        hook_js += f"process.on('exit', () => process.stdout.write({json.dumps(after_stdout)}));"
    encoded_hook = base64.b64encode(hook_js.encode("utf-8")).decode("ascii")
    options.append(f"--import=data:text/javascript;base64,{encoded_hook}")
    monkeypatch.setenv("NODE_OPTIONS", " ".join(options))

    test_desk_check_pdf_frames_multiline_filename_and_excerpt(desk, True)


@pytest.mark.parametrize(
    "bad_output",
    [
        "1:23:45 PM [vite] helper exited before emitting report\n",
        f"{WORK_REPORT_PREFIX}{{}}\n{WORK_REPORT_PREFIX}{{}}\n",
        f"{WORK_REPORT_PREFIX}[]\n",
    ],
    ids=["missing-report", "duplicate-report", "non-object-report"],
)
def test_parse_work_report_refuses_unexpected_helper_output(bad_output):
    with pytest.raises(ValueError, match="Work"):
        _parse_work_report(bad_output)


def test_desk_check_pdf_blank_form_field_and_missing_text_layer(desk):
    import pypdf
    import pypdfium2  # noqa: F401
    from PIL import Image, ImageChops
    from pypdf.generic import (
        ArrayObject,
        DictionaryObject,
        NameObject,
        NumberObject,
        TextStringObject,
    )
    from reportlab.pdfgen import canvas

    blank_path = desk.root.parent / "form_blank.pdf"
    pdf = canvas.Canvas(str(blank_path), pagesize=(200, 120), cropBox=(0, 0, 180, 100))
    pdf.acroForm.textfield(name="recipient", x=10, y=10, width=120, height=24, value="")
    pdf.acroForm.checkbox(name="optional_opt_in", x=10, y=45, size=16, checked=False)
    pdf.acroForm.textfield(
        name="readonly_code", x=10, y=70, width=80, height=20, value="", fieldFlags="readOnly"
    )
    pdf.showPage()
    pdf.save()
    # Add a non-terminal /Kids container field and verify empty `"pages": []` from ragon-docs.
    writer = pypdf.PdfWriter(clone_from=blank_path)
    child_ref = writer._add_object(
        DictionaryObject(
            {
                NameObject("/T"): TextStringObject("sub"),
                NameObject("/FT"): NameObject("/Tx"),
                NameObject("/V"): TextStringObject("present"),
            }
        )
    )
    parent_ref = writer._add_object(
        DictionaryObject(
            {
                NameObject("/T"): TextStringObject("group"),
                NameObject("/FT"): NameObject("/Tx"),
                NameObject("/Kids"): ArrayObject([child_ref]),
                NameObject("/Ff"): NumberObject(0),
            }
        )
    )
    child_ref.get_object()[NameObject("/Parent")] = parent_ref
    writer._root_object["/AcroForm"]["/Fields"].append(parent_ref)
    path = desk.root.parent / "form.pdf"
    with path.open("wb") as handle:
        writer.write(handle)

    custom_docs = desk.root.parent / "custom-ragon-docs"
    _executable(
        custom_docs,
        f"#!{sys.executable}\nimport json\nprint(json.dumps({{'pages': []}}))\n",
    )
    desk.env["RAGON_DOCS_BIN"] = str(custom_docs)
    result = _check(desk, path)
    assert result.returncode == 1, result.stdout + result.stderr
    assert "1 page." in result.stdout
    assert "Form field 'recipient' is empty." in result.stdout
    assert "optional_opt_in" not in result.stdout
    assert "readonly_code" not in result.stdout
    assert "group" not in result.stdout
    assert "Text layer: absent." in result.stdout
    assert "ragon-docs output was unavailable" not in result.stdout
    blank_img = sorted((desk.root.parent / "tmp/check/form.pdf").glob("run-*/page-1.png"))[-1]
    # Inherited/full MediaBox (200x120 pt at 80 dpi -> 223x134 px) rather than CropBox (180x100 pt).
    assert _image_info(blank_img)[0] == (223, 134)

    filled_writer = pypdf.PdfWriter(clone_from=path)
    filled_writer.update_page_form_field_values(filled_writer.pages[0], {"recipient": "Acme Corp"})
    filled_path = desk.root.parent / "form_filled.pdf"
    with filled_path.open("wb") as handle:
        filled_writer.write(handle)
    filled_result = _check(desk, filled_path)
    assert filled_result.returncode == 0, filled_result.stdout + filled_result.stderr
    filled_img = sorted((desk.root.parent / "tmp/check/form_filled.pdf").glob("run-*/page-1.png"))[
        -1
    ]
    with Image.open(blank_img) as img_a, Image.open(filled_img) as img_b:
        assert ImageChops.difference(img_a, img_b).getbbox() is not None


@pytest.mark.parametrize("override", ["custom-ragon-docs", "./custom-ragon-docs"])
def test_desk_check_relative_extractor_override_ignores_path(desk, override):
    import docx

    path = desk.root.parent / "report.docx"
    document = docx.Document()
    document.add_paragraph("Library fallback text")
    document.save(path)
    desk.host_tool("custom-ragon-docs", "print('unexpected PATH lookup')")
    _executable(
        desk.root.parent / "custom-ragon-docs",
        f"#!{sys.executable}\n"
        'print(\'{"pages": [{"page": 1, "text": "Local extractor text"}]}\')\n',
    )
    desk.env["RAGON_DOCS_BIN"] = override

    result = _check(desk, path)
    assert result.returncode == 0, result.stdout + result.stderr
    assert "Local extractor text" in result.stdout


def test_desk_check_word_converted_pages_include_empty_pages(desk):
    import docx
    import pypdfium2  # noqa: F401
    from reportlab.pdfgen import canvas

    path = desk.root.parent / "report.docx"
    document = docx.Document()
    document.add_paragraph("This is an office report.")
    document.save(path)
    rendered = desk.root.parent / "converted.pdf"
    pdf = canvas.Canvas(str(rendered))
    pdf.drawString(35, 100, "This is an office report.")
    pdf.showPage()
    pdf.showPage()
    pdf.save()
    _office_output(desk, pdf=str(rendered))
    result = _check(desk, path)
    assert result.returncode == 1, result.stdout + result.stderr
    assert "2 pages." in result.stdout
    assert "Page 2 is empty." in result.stdout
    assert "--- page 1 ---\nThis is an office report." in result.stdout


def test_desk_check_spreadsheet_without_office_uses_syntax_and_sheet_markers(desk):
    import openpyxl
    from openpyxl.worksheet.formula import ArrayFormula

    sys.path.insert(0, str(BIN))
    try:
        import desk_check_formats

        assert desk_check_formats._formula_syntax("SUM(1,2)") is True
        assert desk_check_formats._formula_syntax("SUM(1+)") is False
    finally:
        sys.path.remove(str(BIN))

    path = desk.root.parent / "office-free.xlsx"
    book = openpyxl.Workbook()
    book.active["A1"] = "=SUM(1,2)"
    forecast = book.create_sheet("Forecast")
    forecast["A1"] = "=SUM(1+)"
    forecast["A2"] = ArrayFormula("A2:A3", "SUM(1+)")
    book.save(path)
    desk.installed_tool(
        "ragon-docs",
        """
        import json
        print(json.dumps({"pages": [
            {"page": None, "location": "sheet Sheet, rows 1-1", "text": "first sheet"},
            {"page": None, "location": "sheet Forecast, rows 1-1", "text": "second sheet"},
        ]}))
        """,
    )
    result = _check(desk, path)
    assert result.returncode == 1, result.stdout + result.stderr
    assert result.stdout.splitlines()[0] == "Looked at as text only: LibreOffice is not installed"
    assert "2 sheets." in result.stdout
    assert "Formula syntax checked." in result.stdout
    assert "Forecast!A1 has invalid formula syntax." in result.stdout
    assert "Forecast!A2 has invalid formula syntax." in result.stdout
    assert "Sheet!A1 has invalid formula syntax." not in result.stdout
    assert "--- sheet Sheet, rows 1-1 ---\nfirst sheet" in result.stdout
    assert "--- sheet Forecast, rows 1-1 ---\nsecond sheet" in result.stdout

    products = (
        Path(__file__).resolve().parent / "desk/sheet/10_csv_to_typed_xlsx/reference/products.xlsx"
    )
    ref_result = _check(desk, products)
    assert ref_result.returncode == 0, ref_result.stdout + ref_result.stderr


def test_desk_check_spreadsheet_rejects_adjacent_operands_and_accepts_references(desk):
    import openpyxl

    path = desk.root.parent / "references.xlsx"
    book = openpyxl.Workbook()
    for row, formula in enumerate(
        (
            '=1+"x"2',
            "=1 2",
            "=(1)(2)",
            "=SUM(A1:B3 B2:C4)",
            "=SUM((A1,A3))",
            "=SUM(A1 : B2)",
            "=SUM(INDEX(A:A,1):A3)",
            "=IF(TRUE,,--1%)",
            "=SUM({1,2;3,4})",
        ),
        1,
    ):
        book.active.cell(row, 5, formula)
    book.save(path)

    result = _check(desk, path)
    assert result.returncode == 1, result.stdout + result.stderr
    assert [line for line in result.stdout.splitlines() if "invalid formula syntax" in line] == [
        f"- Sheet!E{row} has invalid formula syntax." for row in (1, 2, 3)
    ]


@pytest.mark.parametrize(("absolute", "found"), [(True, True), (False, False)])
def test_a_relative_windows_install_folder_is_never_used(tmp_path, monkeypatch, absolute, found):
    office_command = runpy.run_path(str(BIN / "desk_tool.py"))["office_command"]
    monkeypatch.setitem(office_command.__globals__, "WINDOWS", True)
    monkeypatch.setitem(office_command.__globals__, "ROOT", tmp_path / "desk")
    monkeypatch.setitem(office_command.__globals__, "native_command", lambda *_: None)
    monkeypatch.setattr(sys, "platform", "win32")
    soffice = tmp_path / "local/LibreOffice/program/soffice.exe"
    _executable(soffice, "")
    monkeypatch.chdir(tmp_path)
    for folder in ("ProgramFiles", "ProgramFiles(x86)"):
        monkeypatch.delenv(folder, raising=False)
    monkeypatch.setenv("LOCALAPPDATA", str(tmp_path / "local") if absolute else "local")
    assert office_command() == (soffice if found else None)


@pytest.mark.parametrize(("console", "expected"), [(True, "soffice.com"), (False, "soffice.exe")])
def test_windows_office_prefers_the_console_launcher(tmp_path, monkeypatch, console, expected):
    # soffice.exe shows --version in a dialog that hangs a headless session on Windows;
    # soffice.com beside it answers on the console, so the shim runs it when it is there.
    monkeypatch.syspath_prepend(str(BIN))
    desk_tool = runpy.run_path(str(BIN / "desk_tool.py"))
    office = tmp_path / "office"
    _executable(office / "soffice.exe", "")
    if console:
        _executable(office / "soffice.com", "")
    office_command = desk_tool["office_command"]
    monkeypatch.setitem(office_command.__globals__, "ROOT", tmp_path)
    monkeypatch.setitem(office_command.__globals__, "WINDOWS", True)
    monkeypatch.setitem(office_command.__globals__, "native_command", lambda *_: None)
    monkeypatch.setattr(sys, "platform", "win32")
    for folder in ("ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"):
        monkeypatch.delenv(folder, raising=False)
    assert office_command() == office / expected


def test_the_check_report_is_utf8_whatever_the_code_page(monkeypatch):
    # Windows runs the checker under -I, which ignores PYTHONUTF8, so a pipe gets cp1252
    # and an en dash in a text excerpt reached the eval as byte 0x96; main("check") pins UTF-8.
    monkeypatch.syspath_prepend(str(BIN))
    desk_tool = runpy.run_path(str(BIN / "desk_tool.py"))
    excerpt = f"Lease Renewal {chr(0x2013)} Suite 4B"
    fake_check = ModuleType("desk_check")

    def emit_report(_args, **_kwargs):
        print(excerpt)
        print(excerpt, file=sys.stderr)
        return 0

    monkeypatch.setattr(fake_check, "check", emit_report, raising=False)
    monkeypatch.setitem(sys.modules, "desk_check", fake_check)
    raw_out = io.BytesIO()
    raw_err = io.BytesIO()
    stdout = io.TextIOWrapper(raw_out, encoding="cp1252")
    stderr = io.TextIOWrapper(raw_err, encoding="cp1252")
    monkeypatch.setattr(sys, "stdout", stdout)
    monkeypatch.setattr(sys, "stderr", stderr)
    assert desk_tool["main"]("check", ["report.docx"]) == 0
    stdout.flush()
    stderr.flush()
    assert raw_out.getvalue().decode("utf-8").strip() == excerpt
    assert raw_err.getvalue().decode("utf-8").strip() == excerpt


def test_check_encrypted_xlsx_reports_password(desk, tmp_path):
    import openpyxl

    locked = tmp_path / "locked.xlsx"
    shutil.copyfile(Path(__file__).with_name("fixtures") / "desk-encrypted-workbook.xlsx", locked)
    damaged = tmp_path / "damaged.xlsx"
    damaged.write_bytes(b"not an Excel document")
    unlocked = tmp_path / "unlocked.xlsx"
    book = openpyxl.Workbook()
    book.active.append(["pens", 12])
    book.create_sheet("Summary")
    book.save(unlocked)
    sources = (locked, damaged, unlocked)
    original = [path.read_bytes() for path in sources]

    encrypted, corrupt, unencrypted = (_check(desk, path) for path in sources)

    assert [path.read_bytes() for path in sources] == original
    assert (encrypted.returncode, corrupt.returncode, unencrypted.returncode) == (2, 2, 0)
    assert "File is not a zip file" in corrupt.stdout
    assert "2 sheets" in unencrypted.stdout
    assert "requires a password" in encrypted.stdout
