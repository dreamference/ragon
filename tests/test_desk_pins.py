"""Validate the desk release pins without downloading or installing anything."""

import base64
import json
import re
from pathlib import Path
from typing import Final

import pytest

PINS: Final[Path] = Path(__file__).resolve().parents[1] / "ragon-rs" / "desk-env" / "pins"
NODE_ARCHIVES: Final[dict[str, str]] = {
    "aarch64-apple-darwin": "darwin-arm64.tar.gz",
    "aarch64-unknown-linux-gnu": "linux-arm64.tar.xz",
    "x86_64-apple-darwin": "darwin-x64.tar.gz",
    "x86_64-pc-windows-msvc": "win-x64.zip",
    "x86_64-unknown-linux-gnu": "linux-x64.tar.xz",
}
PYTHON_DISTRIBUTIONS: Final[frozenset[str]] = frozenset(
    {
        "cffi",
        "charset-normalizer",
        "contourpy",
        "cryptography",
        "cycler",
        "et-xmlfile",
        "fonttools",
        "kiwisolver",
        "lxml",
        "matplotlib",
        "numpy",
        "olefile",
        "openpyxl",
        "packaging",
        "pandas",
        "pdf2image",
        "pdfminer-six",
        "pdfplumber",
        "pillow",
        "pycparser",
        "pyparsing",
        "pypdf",
        "pypdfium2",
        "python-dateutil",
        "python-docx",
        "python-pptx",
        "reportlab",
        "typing-extensions",
        "tzdata",
        "xlsxwriter",
    }
)
NODE_LIBRARIES: Final[frozenset[str]] = frozenset(
    {"fontkit", "linebreak", "mathjax-full", "pptxgenjs", "prismjs", "skia-canvas"}
)
NATIVE_SKIA_PACKAGES: Final[frozenset[str]] = frozenset(
    {"darwin-arm64", "darwin-x64", "linux-arm64-glibc", "linux-x64-glibc", "win32-x64"}
)
PERMISSIVE_LICENSES: Final[frozenset[str]] = frozenset(
    {
        "0BSD",
        "Apache-2.0",
        "BSD-2-Clause",
        "BSD-3-Clause",
        "CC0-1.0",
        "ISC",
        "LicenseRef-Matplotlib",
        "MIT",
        "MIT-0",
        "MIT-CMU",
        "PSF-2.0",
        "Zlib",
    }
)
REQUIREMENT: Final[re.Pattern[str]] = re.compile(
    r"(?P<name>[a-z0-9]+(?:-[a-z0-9]+)*)==[0-9][a-zA-Z0-9.!+]*"
    r" --hash=sha256:(?P<digest>[a-f0-9]{64}) # license: (?P<license>\S.+)"
)
EXCEPTIONS: Final[dict[str, dict[str, str | tuple[str, ...]]]] = {
    "numpy": {
        "license": "GPL-3.0-or-later WITH GCC-exception-3.1",
        "component": "GCC runtime library (libgfortran, libquadmath, libgcc) linked into bundled OpenBLAS",
        "version": "2.5.5",
        "words": ("libgfortran", "libquadmath", "libgcc", "OpenBLAS"),
    },
    "reportlab": {
        "license": "GPL-2.0-or-later with a document-embedding exception",
        "component": "DarkGarden Type 1 fonts (seven files: binaries, AFM metrics and source)",
        "version": "5.1.2",
        "words": ("seven DarkGarden Type 1 font files", "AFM metrics"),
    },
}
NOTICES_PATH: Final[str] = "ragon-rs/desk-env/pins/THIRD_PARTY_NOTICES.md"
SHA256: Final[re.Pattern[str]] = re.compile(r"[a-f0-9]{64}")
SHA512_BYTES: Final[int] = 64
NPM_LOCKFILE_VERSION: Final[int] = 3


def _check_license(expression: str) -> None:
    identifiers = re.split(r" (?:AND|OR) ", expression.removeprefix("(").removesuffix(")"))
    assert set(identifiers) <= PERMISSIVE_LICENSES, expression


@pytest.mark.parametrize("target", NODE_ARCHIVES)
def test_python_wheel_pins(target: str) -> None:
    """Require one hashed wheel line per distribution on each release target."""
    names = set()
    reviews = json.loads((PINS / "wheel-bundles.json").read_text(encoding="utf-8"))
    for line in (PINS / f"python-{target}.txt").read_text(encoding="utf-8").splitlines():
        if not line or line.startswith("#"):
            continue
        requirement = REQUIREMENT.fullmatch(line)
        assert requirement is not None, line
        name = requirement["name"]
        assert name not in names, name
        names.add(name)
        _check_license(requirement["license"])
        if name in {"numpy", "reportlab"}:
            review = reviews[requirement["digest"]]
            assert review["distribution"] == name
            assert review["release_status"] == "approved_exception"
    assert names == PYTHON_DISTRIBUTIONS


def test_wheel_bundle_statuses_fail_closed() -> None:
    """Allow only clear wheels and the two owner-approved, documented exceptions."""
    reviews = json.loads((PINS / "wheel-bundles.json").read_text(encoding="utf-8"))
    notices = " ".join(
        (PINS / "THIRD_PARTY_NOTICES.md").read_text(encoding="utf-8").replace("`", "").split()
    )
    approved = set()
    for digest, review in reviews.items():
        assert SHA256.fullmatch(digest), digest
        assert review["release_status"] in {"clear", "approved_exception"}, digest
        if review["release_status"] == "clear":
            assert review["license"] is None and review["bundled_component"] is None, digest
            continue
        name = review["distribution"]
        assert name in EXCEPTIONS, digest
        exception = EXCEPTIONS[name]
        assert review["license"] == exception["license"], digest
        assert review["bundled_component"] == exception["component"], digest
        assert review["exception_notice"] == NOTICES_PATH, digest
        approved.add(name)
        assert str(exception["license"]) in notices, name
        assert digest in notices, digest
        for word in exception["words"]:
            assert word in notices, (name, word)
    assert approved == set(EXCEPTIONS)
    assert "### NumPy 2.5.5" in notices
    assert "### ReportLab 5.1.2" in notices
    assert "reportlab-5.1.2-py3-none-any.whl" in notices
    assert "Approved bundled copyleft component exceptions" in notices


def test_node_runtime_pins() -> None:
    """Require an official Node archive and a checksum for each release target."""
    runtime = json.loads((PINS / "node.json").read_text(encoding="utf-8"))
    version = runtime["version"]
    assert re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+", version)
    assert runtime["license"] == "MIT"
    base = f"https://nodejs.org/dist/v{version}"
    assert runtime["checksums"] == f"{base}/SHASUMS256.txt"
    assert runtime["archives"].keys() == NODE_ARCHIVES.keys()
    for target, suffix in NODE_ARCHIVES.items():
        archive = runtime["archives"][target]
        archive_version = archive.get("version", version)
        assert re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+", archive_version)
        archive_base = f"https://nodejs.org/dist/v{archive_version}"
        assert archive.get("checksums", runtime["checksums"]) == f"{archive_base}/SHASUMS256.txt"
        assert archive["url"] == f"{archive_base}/node-v{archive_version}-{suffix}"
        assert SHA256.fullmatch(archive["sha256"])


def test_node_package_pins() -> None:
    """Require pinned direct and transitive tarballs, including native Skia."""
    manifest = json.loads((PINS / "package.json").read_text(encoding="utf-8"))
    lock = json.loads((PINS / "package-lock.json").read_text(encoding="utf-8"))
    assert lock["lockfileVersion"] == NPM_LOCKFILE_VERSION
    packages = lock["packages"]
    dependencies = manifest["dependencies"]
    assert dependencies.keys() == NODE_LIBRARIES
    assert packages[""]["dependencies"] == dependencies
    for name, version in dependencies.items():
        assert packages[f"node_modules/{name}"]["version"] == version
    for name in NATIVE_SKIA_PACKAGES:
        native = packages[f"node_modules/@skia-canvas/{name}"]
        assert native["optional"] is True
        assert native["version"] == dependencies["skia-canvas"]
    for path, package in packages.items():
        if not path:
            continue
        assert package["resolved"].startswith("https://registry.npmjs.org/")
        algorithm, hash_b64 = package["integrity"].split("-", 1)
        assert algorithm == "sha512", path
        assert len(base64.b64decode(hash_b64, validate=True)) == SHA512_BYTES, path
        for name in package.get("dependencies", {}) | package.get("optionalDependencies", {}):
            assert f"node_modules/{name}" in packages, (path, name)
        license_expression = package["license"]
        if path == "node_modules/jszip" and license_expression == "(MIT OR GPL-3.0-or-later)":
            license_expression = "MIT"
        _check_license(license_expression)


def test_the_undo_workspace_does_not_use_the_rustix_symlink_flag() -> None:
    """Rustix 1.1.4 (the launcher's lockfile) has no OFlags::SYMLINK, so macOS would not build."""
    undo = PINS.parents[1] / "desk" / "src" / "undo"
    sources = {path: path.read_text(encoding="utf-8") for path in undo.rglob("*.rs")}
    assert [path.name for path, text in sources.items() if "OFlags::SYMLINK" in text] == []
    assert "libc::O_SYMLINK" in sources[undo / "workspace" / "os_unix.rs"]
