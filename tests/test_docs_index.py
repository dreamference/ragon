"""The Python side of the local file index.

The Python side of the local file index (specs/DREAMFERENCE_RAGON_LOCAL_INDEX.md): the pinned
run-time files `ragon-admin docs setup` installs, and the docs egress scenario's verdict. Nothing
here downloads anything or runs strace: fetches are stubbed, traces are text.
"""

import gc
import hashlib
import io
import os
import pathlib
import re
import sys
import tarfile
import warnings
import zipfile

import pytest

from dreamference.audit.docs_egress_audit import DocsEgressAudit
from dreamference.audit.strace_parser import StraceParser
from dreamference.runner import docs_index_setup
from dreamference.runner.docs_index_setup import DocsIndexSetup


def _tarball(members):
    buffer = io.BytesIO()
    with tarfile.open(fileobj=buffer, mode="w:gz") as archive:
        for name, data in members.items():
            info = tarfile.TarInfo(name)
            info.size = len(data)
            archive.addfile(info, io.BytesIO(data))
    return buffer.getvalue()


@pytest.fixture
def pinned(tmp_path, monkeypatch):
    """Pins pointing at in-memory archives and model files, and the install dirs under tmp."""
    pdfium = _tarball({"lib/libpdfium.so": b"pdfium"})
    ort = _tarball({"ort/lib/libonnxruntime.so.1.30.0": b"onnxruntime"})
    files = {
        "https://x/pdfium.tgz": pdfium,
        "https://x/ort.tgz": ort,
    }

    def sha(data):
        return hashlib.sha256(data).hexdigest()

    monkeypatch.setattr(
        docs_index_setup,
        "LIBRARIES",
        {
            "aarch64": [
                ("https://x/pdfium.tgz", sha(pdfium), "lib/libpdfium.so", "libpdfium.so"),
                (
                    "https://x/ort.tgz",
                    sha(ort),
                    "ort/lib/libonnxruntime.so.1.30.0",
                    "libonnxruntime.so",
                ),
            ]
        },
    )
    model = {"onnx/model_int8.onnx": b"weights", "tokenizer.json": b"{}"}
    monkeypatch.setattr(
        docs_index_setup,
        "MODEL_FILES",
        [
            ("onnx/model_int8.onnx", sha(model["onnx/model_int8.onnx"]), "model.onnx"),
            ("tokenizer.json", sha(model["tokenizer.json"]), "tokenizer.json"),
        ],
    )
    for path, data in model.items():
        files[
            f"https://huggingface.co/{docs_index_setup.MODEL_REPO}/resolve/{docs_index_setup.MODEL_REVISION}/{path}"
        ] = data
    monkeypatch.setattr(docs_index_setup, "DOCS_LIB_DIR", str(tmp_path / "lib" / "ragon-docs"))
    monkeypatch.setattr(docs_index_setup, "DOCS_MODEL_DIR", str(tmp_path / "models" / "m"))
    monkeypatch.setattr(docs_index_setup, "OCR_DIR", str(tmp_path / "models" / "ocr"))
    # OCR's files: a model, the script model under tessdata/, and a package whose library is
    # taken out by the (stubbed) dpkg-deb.
    files["https://x/det.onnx"] = b"det"
    files["https://x/osd"] = b"osd"
    files["https://x/lept.deb"] = b"!<arch> lept"
    monkeypatch.setattr(
        docs_index_setup,
        "OCR_FILES",
        [
            ("https://x/det.onnx", sha(b"det"), "det.onnx"),
            ("https://x/osd", sha(b"osd"), "tessdata/osd.traineddata"),
        ],
    )
    monkeypatch.setattr(
        docs_index_setup,
        "TESSERACT_PACKAGES",
        {
            "aarch64": [
                (
                    "https://x/lept.deb",
                    sha(b"!<arch> lept"),
                    "./usr/lib/liblept.so.5.0.4",
                    "liblept.so.5",
                )
            ]
        },
    )
    monkeypatch.setattr(
        DocsIndexSetup,
        "deb_member",
        classmethod(lambda cls, package, member: package + b":" + member.encode()),
    )
    fetched = []

    def fake_fetch(cls, url, expected):
        fetched.append(url)
        data = files[url]
        if hashlib.sha256(data).hexdigest() != expected:
            raise ValueError("mismatch")
        return data

    monkeypatch.setattr(DocsIndexSetup, "fetch", classmethod(fake_fetch))
    return tmp_path, files, fetched


def test_setup_installs_each_pinned_file_once(pinned):
    tmp_path, _, fetched = pinned
    assert DocsIndexSetup.missing("aarch64") == [
        "libpdfium.so",
        "libonnxruntime.so",
        "model.onnx",
        "tokenizer.json",
        "liblept.so.5",
        "det.onnx",
        "tessdata/osd.traineddata",
    ]
    assert DocsIndexSetup.install("aarch64") is True
    assert (tmp_path / "lib" / "ragon-docs" / "libpdfium.so").read_bytes() == b"pdfium"
    assert (tmp_path / "lib" / "ragon-docs" / "libonnxruntime.so").read_bytes() == b"onnxruntime"
    assert (tmp_path / "models" / "m" / "model.onnx").read_bytes() == b"weights"
    assert (
        tmp_path / "lib" / "ragon-docs" / "liblept.so.5"
    ).read_bytes() == b"!<arch> lept:./usr/lib/liblept.so.5.0.4"
    assert (tmp_path / "models" / "ocr" / "tessdata" / "osd.traineddata").read_bytes() == b"osd"
    assert len(fetched) == 7
    assert DocsIndexSetup.missing("aarch64") == []
    assert DocsIndexSetup.install("aarch64") is True
    assert len(fetched) == 7, "nothing is fetched again"


@pytest.mark.xfail(strict=True, raises=AssertionError, reason="bug #6167: optional OCR changes readiness")
def test_admin_docs_card_is_ready_without_optional_ocr(pinned, monkeypatch):
    from dreamference.admin.runner import AdminRunner
    from dreamference.runner.codex_branded_builder import CodexBrandedBuilder

    tmp_path, _, _ = pinned
    monkeypatch.setattr(docs_index_setup.platform, "machine", lambda: "aarch64")
    monkeypatch.setattr(CodexBrandedBuilder, "executable_path", lambda: str(tmp_path / "ragon"))
    (tmp_path / "ragon-docs").touch()
    if not DocsIndexSetup.install("aarch64"):
        pytest.fail("could not install the pinned fixture")
    (tmp_path / "models" / "ocr" / "det.onnx").unlink()
    card = AdminRunner._docs_card()
    assert card["settings"]["ocrReady"] is False
    assert card["settings"]["runtimeReady"] is True
    assert card["enabled"] is True
    assert card["state"] == "ready"


def test_a_failed_write_leaves_no_staging_file(tmp_path, monkeypatch):
    # Each write stages under a new name, so one that failed (a full disk) left its partial file
    # beside the target every time.
    real_fdopen = os.fdopen

    class FullDisk:
        def __init__(self, fd, mode):
            self.handle = real_fdopen(fd, mode)

        def __enter__(self):
            return self

        def __exit__(self, *exc):
            self.handle.close()

        def write(self, data):
            self.handle.write(data[:3])
            raise OSError(28, "No space left on device")

    monkeypatch.setattr(docs_index_setup.os, "fdopen", FullDisk)
    target = tmp_path / "lib" / "libpdfium.so"
    with pytest.raises(OSError):
        DocsIndexSetup._install_bytes(b"a library", str(target))
    assert list((tmp_path / "lib").iterdir()) == []


def test_checking_the_pins_closes_every_stamp_it_reads(pinned):
    # A stamp opened and left to the collector is a ResourceWarning on every check, which
    # `missing_ocr()`, the same check for OCR's files, never had.
    assert DocsIndexSetup.install("aarch64") is True
    gc.collect()  # What earlier tests left open is told before the check, not during it.
    with warnings.catch_warnings(record=True) as caught:
        warnings.simplefilter("always")
        assert DocsIndexSetup.missing("aarch64") == []
        gc.collect()
    # Another thread's file may still be dropped meanwhile: only the check's own folder counts.
    own = str(pinned[0])
    assert not [
        w for w in caught if issubclass(w.category, ResourceWarning) and own in str(w.message)
    ]


def test_the_stamp_check_does_not_count_another_tests_unclosed_file(pinned, tmp_path_factory):
    """An open file in a reference cycle is told at the next collection, whoever runs it."""
    other = tmp_path_factory.mktemp("another-test") / "left-open"
    other.write_text("")
    enabled = gc.isenabled()
    gc.disable()  # Nothing collects the cycle before the check does.
    try:
        cycle = [other.open()]
        cycle.append(cycle)
        del cycle
        test_checking_the_pins_closes_every_stamp_it_reads(pinned)
    finally:
        if enabled:
            gc.enable()


def test_a_failed_ocr_download_leaves_the_index_installed(pinned):
    tmp_path, files, _ = pinned
    files["https://x/det.onnx"] = b"tampered"
    assert DocsIndexSetup.install("aarch64") is True, "OCR is optional"
    assert (tmp_path / "models" / "m" / "model.onnx").read_bytes() == b"weights"
    assert "det.onnx" in DocsIndexSetup.missing_ocr("aarch64")
    files["https://x/det.onnx"] = b"det"
    assert DocsIndexSetup.install("aarch64") is True
    assert DocsIndexSetup.missing_ocr("aarch64") == [], "a later setup completes OCR"


def test_docs_index_setup_install_ocr_fetches_only_the_names_in_todo(pinned):
    tmp_path, _, _ = pinned
    assert DocsIndexSetup.install_ocr("aarch64", {"liblept.so.5"}) is True
    assert (tmp_path / "lib" / "ragon-docs" / "liblept.so.5").is_file()
    assert not (tmp_path / "models" / "ocr" / "det.onnx").exists()
    assert DocsIndexSetup.install_ocr("aarch64", {"det.onnx"}) is True
    assert (tmp_path / "models" / "ocr" / "det.onnx").read_bytes() == b"det"
    assert not (tmp_path / "models" / "ocr" / "tessdata" / "osd.traineddata").exists()


def test_a_file_that_does_not_match_its_pin_is_refused(pinned):
    tmp_path, files, _ = pinned
    files["https://x/ort.tgz"] = _tarball({"ort/lib/libonnxruntime.so.1.30.0": b"tampered"})
    assert DocsIndexSetup.install("aarch64") is False
    assert not (tmp_path / "lib" / "ragon-docs" / "libonnxruntime.so").exists()


def test_an_unknown_machine_is_refused_without_a_download(pinned):
    _, _, fetched = pinned
    assert DocsIndexSetup.install("riscv64") is False
    assert fetched == []


def test_a_pinned_archive_without_its_library_installs_nothing_of_it(pinned, monkeypatch):
    tmp_path, files, _ = pinned
    # A directory where the library should be: tarfile hands back no file for it.
    buffer = io.BytesIO()
    with tarfile.open(fileobj=buffer, mode="w:gz") as archive:
        info = tarfile.TarInfo("lib/libpdfium.so")
        info.type = tarfile.DIRTYPE
        archive.addfile(info)
    empty = buffer.getvalue()
    files["https://x/pdfium.tgz"] = empty
    libraries = docs_index_setup.LIBRARIES["aarch64"]
    monkeypatch.setitem(
        docs_index_setup.LIBRARIES,
        "aarch64",
        [
            ("https://x/pdfium.tgz", hashlib.sha256(empty).hexdigest(), *libraries[0][2:]),
            libraries[1],
        ],
    )
    assert DocsIndexSetup.install("aarch64") is False
    target = tmp_path / "lib" / "ragon-docs" / "libpdfium.so"
    assert not target.exists()
    assert not pathlib.Path(DocsIndexSetup.stamp_path(str(target))).exists(), (
        "no pin without the file"
    )


class _Response(io.BytesIO):
    def __enter__(self):
        return self

    def __exit__(self, *exc):
        return False


def test_the_download_itself_refuses_content_that_does_not_match_its_pin(monkeypatch):
    # The fixture stubs fetch; this is the real one, with only the network replaced.
    monkeypatch.setattr(
        docs_index_setup.urllib.request, "urlopen", lambda url, timeout: _Response(b"tampered")
    )
    good = hashlib.sha256(b"tampered").hexdigest()
    assert DocsIndexSetup.fetch("https://x/f", good) == b"tampered"
    with pytest.raises(ValueError, match="expected"):
        DocsIndexSetup.fetch("https://x/f", hashlib.sha256(b"pinned").hexdigest())


def test_a_tesseract_package_is_refused_without_dpkg_deb_or_its_file(monkeypatch):
    class Done:
        def __init__(self, returncode, stdout=b"", stderr=b""):
            self.returncode, self.stdout, self.stderr = returncode, stdout, stderr

    monkeypatch.setattr(docs_index_setup.shutil, "which", lambda name: None)
    monkeypatch.setattr(
        docs_index_setup.subprocess, "run", lambda *a, **k: pytest.fail("no dpkg-deb to run")
    )
    with pytest.raises(ValueError, match="dpkg-deb"):
        DocsIndexSetup.deb_member(b"!<arch>", "./usr/lib/liblept.so.5")

    monkeypatch.setattr(docs_index_setup.shutil, "which", lambda name: "/usr/bin/dpkg-deb")
    monkeypatch.setattr(
        docs_index_setup.subprocess, "run", lambda *a, **k: Done(2, stderr=b"not a debian archive")
    )
    with pytest.raises(ValueError, match="not a debian archive"):
        DocsIndexSetup.deb_member(b"junk", "./usr/lib/liblept.so.5")

    plain = io.BytesIO()
    with tarfile.open(fileobj=plain, mode="w:") as archive:
        info = tarfile.TarInfo("./usr/lib/liblept.so.5")
        info.type = tarfile.DIRTYPE
        archive.addfile(info)
    monkeypatch.setattr(
        docs_index_setup.subprocess, "run", lambda *a, **k: Done(0, stdout=plain.getvalue())
    )
    with pytest.raises(ValueError, match="is not in the package"):
        DocsIndexSetup.deb_member(b"!<arch>", "./usr/lib/liblept.so.5")


def test_docs_index_setup_deb_member_returns_the_package_file(monkeypatch):
    class Done:
        def __init__(self, returncode, stdout=b"", stderr=b""):
            self.returncode, self.stdout, self.stderr = returncode, stdout, stderr

    plain = io.BytesIO()
    with tarfile.open(fileobj=plain, mode="w:") as archive:
        info = tarfile.TarInfo("./usr/lib/liblept.so.5")
        info.size = len(b"leptonica")
        archive.addfile(info, io.BytesIO(b"leptonica"))
    monkeypatch.setattr(docs_index_setup.shutil, "which", lambda name: "/usr/bin/dpkg-deb")
    monkeypatch.setattr(
        docs_index_setup.subprocess, "run", lambda *a, **k: Done(0, stdout=plain.getvalue())
    )
    assert DocsIndexSetup.deb_member(b"!<arch>", "./usr/lib/liblept.so.5") == b"leptonica"


def test_onnxruntime_is_pinned_to_the_pypi_wheel_of_each_machine():
    ort = {m: e[1] for m, e in docs_index_setup.LIBRARIES.items()}
    base = "https://files.pythonhosted.org/packages/"
    assert ort["x86_64"][0].startswith(base) and ort["x86_64"][0].endswith(
        "manylinux_2_28_x86_64.whl"
    )
    assert ort["aarch64"][0].startswith(base) and ort["aarch64"][0].endswith(
        "manylinux_2_28_aarch64.whl"
    )
    assert ort["x86_64"][1] == "fa688e7891a6aa206636fe7372e27ee75fd17713289f6b4fc7b190e0a7de9328"
    assert ort["aarch64"][1] == "6c32a000d5139a38ba9349030b0032e3331acb559d596b22738d9d2b343a2b83"
    for entry in ort.values():
        assert entry[2] == "onnxruntime/capi/libonnxruntime.so.1.30.0"


def test_a_library_is_extracted_from_a_zip_wheel_with_its_checksum_kept(pinned, monkeypatch):
    tmp_path, files, _ = pinned
    buffer = io.BytesIO()
    with zipfile.ZipFile(buffer, "w") as bundle:
        bundle.writestr("onnxruntime/capi/libonnxruntime.so.1.30.0", b"from-wheel")
    wheel = buffer.getvalue()
    files["https://x/ort.whl"] = wheel
    libraries = docs_index_setup.LIBRARIES["aarch64"]
    monkeypatch.setattr(
        docs_index_setup,
        "LIBRARIES",
        {
            "aarch64": [
                libraries[0],
                (
                    "https://x/ort.whl",
                    hashlib.sha256(wheel).hexdigest(),
                    "onnxruntime/capi/libonnxruntime.so.1.30.0",
                    "libonnxruntime.so",
                ),
            ]
        },
    )
    assert DocsIndexSetup.install("aarch64") is True
    assert (tmp_path / "lib" / "ragon-docs" / "libonnxruntime.so").read_bytes() == b"from-wheel"
    files["https://x/ort.whl"] = wheel + b"x"
    (tmp_path / "lib" / "ragon-docs" / "libonnxruntime.so").unlink()
    assert DocsIndexSetup.install("aarch64") is False


def test_a_member_missing_from_a_zip_is_refused():
    buffer = io.BytesIO()
    with zipfile.ZipFile(buffer, "w") as bundle:
        bundle.writestr("other", b"x")
    assert DocsIndexSetup._archive_member(buffer.getvalue(), "onnxruntime/x.so") is None


def test_the_real_pins_cover_both_linux_machines_and_the_measured_model():
    assert set(docs_index_setup.LIBRARIES) == {"aarch64", "x86_64"}
    for entries in docs_index_setup.LIBRARIES.values():
        assert [name for *_, name in entries] == ["libpdfium.so", "libonnxruntime.so"]
        for url, sha, _, _ in entries:
            assert url.startswith("https://") and len(sha) == 64
            assert "github.com/microsoft/onnxruntime" not in url
    assert docs_index_setup.PDFIUM_RELEASE == "chromium/8076"
    assert [name for *_, name in docs_index_setup.MODEL_FILES] == ["model.onnx", "tokenizer.json"]
    assert docs_index_setup.MODEL_FILES[0][0] == "onnx/model_int8.onnx"
    # OCR: the libraries per machine, the route's seven models and Tesseract's script model, which
    # are the files `ragon-docs` looks for (ragon-docs-rs/src/ocr/mod.rs, MODEL_FILES).
    assert set(docs_index_setup.TESSERACT_PACKAGES) == {"aarch64", "x86_64"}
    for entries in docs_index_setup.TESSERACT_PACKAGES.values():
        assert [name for *_, name in entries] == ["liblept.so.5", "libtesseract.so.5"]
        for url, sha, member, _ in entries:
            assert (
                url.startswith("http://")
                and url.endswith(".deb")
                and len(sha) == 64
                and member.startswith("./usr/lib/")
            )
    repo = pathlib.Path(__file__).resolve().parent.parent
    source = (repo / "ragon-docs-rs" / "src" / "ocr" / "mod.rs").read_text(encoding="utf-8")
    wanted = re.findall(r'pub const \w+: &str = "([^"]+\.(?:onnx|traineddata))";', source)
    assert sorted(wanted) == sorted(name for *_, name in docs_index_setup.OCR_FILES)
    assert all(len(sha) == 64 for _, sha, _ in docs_index_setup.OCR_FILES)
    assert f'RAPIDOCR_VERSION: &str = "{docs_index_setup.RAPIDOCR_VERSION}"' in source


# -- the docs egress scenario -------------------------------------------------------------------

CLEAN = """\
100 execve("/opt/ragon-docs", ["ragon-docs", "index"], 0x0 /* 3 vars */) = 0
100 connect(3, {sa_family=AF_UNIX, sun_path="/run/user/1000/bus"}, 110) = 0
101 execve("/usr/bin/bwrap", ["bwrap", "--unshare-net"], 0x0 /* 3 vars */) = 0
"""


def test_a_trace_with_no_destination_passes_once_the_work_was_done():
    trace = StraceParser.parse(CLEAN)
    assert DocsEgressAudit.judge(trace, indexed=True, found=True).status == "pass"
    assert DocsEgressAudit.judge(trace, indexed=False, found=True).status == "trace failed"
    assert DocsEgressAudit.judge(trace, indexed=True, found=False).status == "trace failed"


def test_any_destination_fails_even_on_loopback():
    for line in (
        '102 connect(5, {sa_family=AF_INET, sin_port=htons(8000), sin_addr=inet_addr("127.0.0.1")}, 16) = 0\n',
        '102 connect(5, {sa_family=AF_INET, sin_port=htons(443), sin_addr=inet_addr("140.82.112.3")}, 16) = -1 EINPROGRESS\n',  # noqa: E501
        '102 connect(5, {sa_family=AF_INET, sin_port=htons(53), sin_addr=inet_addr("127.0.0.53")}, 16) = 0\n',
    ):
        verdict = DocsEgressAudit.judge(StraceParser.parse(CLEAN + line), indexed=True, found=True)
        assert verdict.status == "fail", line
        assert verdict.exit_code == 1


def test_the_fixture_is_a_readable_pdf_and_a_folder_the_index_takes(tmp_path):
    folder = DocsEgressAudit.make_fixture(str(tmp_path))
    assert folder == os.fspath(pathlib.Path(str(tmp_path), "Documents"))
    # Every parser the index has is exercised: a page, a Word file (a ZIP), mail with an attachment.
    assert sorted(entry.name for entry in pathlib.Path(folder).iterdir()) == [
        "gulls.docx",
        "installer.deb",
        "notes.txt",
        "report.pdf",
        "scan.pdf",
        "seabirds.md",
        "survey.eml",
        "terns.html",
    ]
    assert zipfile.is_zipfile(pathlib.Path(folder) / "gulls.docx")
    with pathlib.Path(folder, "report.pdf").open("rb") as handle:
        data = handle.read()
    assert data.startswith(b"%PDF-1.4") and b"startxref" in data
    # The xref offsets point at the objects.
    xref = int(data.rsplit(b"startxref\n", 1)[1].split(b"\n")[0])
    assert data[xref : xref + 4] == b"xref"
    first = int(data[xref:].split(b"\n")[3].split()[0])
    assert data[first : first + 7] == b"1 0 obj"


def test_without_strace_or_ragon_docs_the_trace_fails(monkeypatch, tmp_path):
    import shutil as shutil_module

    monkeypatch.setattr(shutil_module, "which", lambda name: None)
    assert DocsEgressAudit.run(ragon_docs=str(tmp_path / "ragon-docs")) == 2
    monkeypatch.setattr(shutil_module, "which", lambda name: "/usr/bin/strace")
    assert DocsEgressAudit.run(ragon_docs=str(tmp_path / "missing")) == 2


def test_json_writes_the_result_as_timestamp_docs_json(monkeypatch, tmp_path, capsys):
    # `audit egress --docs --json` used to ignore `--json`; the file sits beside the session
    # audit's `<timestamp>-<session>.json`.
    import json
    import shutil as shutil_module

    ragon_docs = tmp_path / "ragon-docs"
    ragon_docs.write_bytes(b"#!/bin/sh\n")
    ragon_docs.chmod(0o755)
    monkeypatch.setenv("CODEX_HOME", str(tmp_path / "codex-home"))
    monkeypatch.setattr(shutil_module, "which", lambda name: "/usr/bin/strace")
    monkeypatch.setattr(
        DocsEgressAudit,
        "trace",
        classmethod(lambda cls, binary, work_dir: (StraceParser.parse(CLEAN), True, True, {})),
    )
    assert DocsEgressAudit.run(ragon_docs=str(ragon_docs)) == 0
    assert not (tmp_path / "codex-home" / "audit").exists()
    assert DocsEgressAudit.run(ragon_docs=str(ragon_docs), write_json=True) == 0
    written = list((tmp_path / "codex-home" / "audit").iterdir())
    assert len(written) == 1 and written[0].name.endswith("-docs.json")
    assert str(written[0]) in capsys.readouterr().out
    result = json.loads(written[0].read_text(encoding="utf-8"))
    assert result["session"] == "docs" and result["verdict"] == "pass" and result["problems"] == []
    assert result["destinations"] == {} and "bwrap" in result["processes"]
    assert result["ragon_docs_sha256"] and result["ragon_docs"] == str(ragon_docs)


def test_every_setting_ragon_docs_reads_reaches_its_mcp_server():
    # `ragon-docs mcp` runs with Codex's short allow-list plus the launcher's FORWARDED_ENV; four
    # `DREAMFERENCE_RAGON_DOCS_*` settings (the embedding model among them) were not in it.
    import re
    from pathlib import Path

    repo = Path(__file__).resolve().parent.parent
    read = set(
        re.findall(
            r'"(DREAMFERENCE_RAGON_DOCS\w*)"',
            (repo / "ragon-docs-rs" / "src" / "config.rs").read_text(encoding="utf-8"),
        )
    )
    launcher = (repo / "ragon-rs" / "src" / "docs_index.rs").read_text(encoding="utf-8")
    forwarded = set(
        re.findall(r'"(\w+)"', launcher.split("const FORWARDED_ENV", 1)[1].split("];", 1)[0])
    )
    assert "DREAMFERENCE_RAGON_DOCS_EMBEDDING_MODEL" in read
    assert read <= forwarded, sorted(read - forwarded)


@pytest.mark.skipif(
    sys.platform == "win32", reason="strace-based egress audit is Linux-only by design"
)
def test_the_docs_audit_leaves_nothing_running_after_a_step_runs_out_of_time(tmp_path, monkeypatch):
    # strace was killed alone at the timeout, so the ragon-docs it traced went on, untraced.
    import stat
    import subprocess
    import time

    from dreamference.audit import docs_egress_audit

    child = tmp_path / "child"
    ragon_docs = tmp_path / "ragon-docs"
    # Slow on purpose: longer than the limit, as a first start under a loaded machine can be.
    ragon_docs.write_text(
        f"#!/bin/sh\nsleep 2\nsleep 30 & echo $! >> '{child}'; wait\n", encoding="utf-8"
    )
    strace = tmp_path / "strace"
    # The stand-in strace runs what follows its `-o <file>` argument.
    strace.write_text(
        '#!/bin/sh\nwhile [ "$1" != -o ]; do shift; done; shift 2; exec "$@"\n', encoding="utf-8"
    )
    for script in (ragon_docs, strace):
        script.chmod(script.stat().st_mode | stat.S_IEXEC)
    monkeypatch.setenv("PATH", f"{tmp_path}:{os.environ['PATH']}")
    monkeypatch.setattr(docs_egress_audit, "RUN_TIMEOUT_S", 1)
    popen, steps = subprocess.Popen, []

    def popen_with_the_limit_from_the_childs_file(*args, **kwargs):
        process = popen(*args, **kwargs)
        communicate = process.communicate

        def limit_from_the_childs_file(data=None, timeout=None):
            # A step's limit starts once its child wrote its pid: without it, nothing to check.
            if timeout == docs_egress_audit.RUN_TIMEOUT_S:
                steps.append(process)
                while process.poll() is None and (
                    not child.exists() or child.read_text(encoding="utf-8").count("\n") < len(steps)
                ):
                    time.sleep(0.01)
            return communicate(data, timeout)

        process.communicate = limit_from_the_childs_file
        return process

    monkeypatch.setattr(subprocess, "Popen", popen_with_the_limit_from_the_childs_file)
    work = tmp_path / "work"
    work.mkdir()
    _, indexed, found, outputs = DocsEgressAudit.trace(str(ragon_docs), str(work))
    assert (indexed, found) == (False, False)
    assert outputs["index"] == "did not finish within 1 s"
    time.sleep(0.2)
    for pid in child.read_text(encoding="utf-8").split():
        with pytest.raises(ProcessLookupError):
            os.kill(int(pid), 0)
