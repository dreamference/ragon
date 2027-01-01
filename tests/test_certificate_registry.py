"""CT-19: every certificate issuing site must have a registry row and proof."""

import os
from pathlib import Path

import pytest
from certificates.makers import issuing_sites
from certificates.registry import assert_registry

ROOT = Path(__file__).resolve().parents[1]
SPEC = "specs/DREAMFERENCE_CERTIFICATES.md"
ROWS = "tests/certificates/"
ROW = """id = "C-5"
name = "Fixture"
ends = true
renewed_by = "the fixture timer"

[[maker]]
at = "dreamference/issuer.py::issue"
call = "x509.builder"
role = "fixture leaf"
clock_test = "tests/test_issuer.py::test_clock"
"""
ISSUER = "def issue():\n    return x509.CertificateBuilder()\n"
PROOF = "def test_clock():\n    assert True\n"


def _write(root: Path, relative: str, text: str) -> None:
    path = root / relative
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text, encoding="utf-8")


@pytest.fixture
def tree(tmp_path: Path) -> Path:
    _write(tmp_path, SPEC, "| C-5 | Fixture |\n### 2.2\n")
    _write(tmp_path, ROWS + "C-05.toml", ROW)
    _write(tmp_path, ROWS + "exceptions.toml", "")
    _write(tmp_path, "dreamference/issuer.py", ISSUER)
    _write(tmp_path, "tests/test_issuer.py", PROOF)
    return tmp_path


def test_ct19_certificate_registry(tmp_path: Path) -> None:
    export = os.environ.get("RAGON_CERTIFICATE_CODEX_EXPORT")
    if export:
        codex = Path(export)
    elif (ROOT / "codex" / "codex-rs").is_dir() or os.environ.get(
        "RAGON_REQUIRE_CODEX_SOURCE"
    ) == "1":
        from dreamference.runner.codex_branded_builder import CodexBrandedBuilder

        codex = tmp_path / "codex-export"
        assert CodexBrandedBuilder.prepare_source(str(codex))
    else:
        codex = None
    assert_registry(ROOT, codex)


def test_ct19_accepts_a_registered_role_with_a_clock_case(tree: Path) -> None:
    assert_registry(tree)


@pytest.mark.parametrize(
    ("path", "replacement", "error"),
    [
        ("dreamference/another.py", ISSUER, "unregistered issuing sites.*another.py"),
        (
            "dreamference/issuer.py",
            ISSUER + "\ndef issue_again():\n    x509.CertificateBuilder()\n",
            "unregistered issuing sites.*issue_again",
        ),
        (
            "dreamference/issuer.py",
            ISSUER.replace("    return", "    x509.CertificateBuilder()\n    return"),
            "unregistered issuing sites.*x509.builder', 2",
        ),
        (
            "dreamference/issuer.py",
            ISSUER.replace("CertificateBuilder", "CertificateSigningRequestBuilder"),
            "stale issuing sites.*issue",
        ),
        (
            ROWS + "C-05.toml",
            ROW.replace("::issue", "::invented"),
            "unregistered issuing sites.*issue",
        ),
        ("tests/test_issuer.py", "", "clock test missing"),
        ("tests/test_issuer.py", "@pytest.mark.skip\n" + PROOF, "clock test missing"),
        ("tests/test_issuer.py", "@pytest.mark.xfail(strict=True)\n" + PROOF, "clock test missing"),
        pytest.param(
            "tests/test_issuer.py",
            "import pytest\npytestmark = pytest.mark.skip\n" + PROOF,
            "clock test missing",
            id="module-skip-mark",
        ),
        pytest.param(
            "tests/test_issuer.py",
            "import pytest\nneeds = pytest.mark.skipif(True, reason='fixture')\n@needs\n" + PROOF,
            "clock test missing",
            id="named-skipif-mark",
        ),
        pytest.param(
            "tests/test_issuer.py",
            "import pytest\n"
            + PROOF.replace("assert True", "pytest.importorskip('absent_fixture')"),
            "clock test missing",
            id="importorskip-in-test",
        ),
        pytest.param(
            "tests/test_issuer.py",
            "import pytest\npytest.skip('fixture', allow_module_level=True)\n" + PROOF,
            "clock test missing",
            id="module-level-skip",
        ),
        (ROWS + "C-05.toml", ROW.replace("the fixture timer", "nobody"), "no renewer"),
        (
            ROWS + "C-05.toml",
            ROW.replace('clock_test = "tests/test_issuer.py::test_clock"', ""),
            "missing clock test",
        ),
    ],
)
def test_ct19_rejects_registry_breaks(tree: Path, path: str, replacement: str, error: str) -> None:
    _write(tree, path, replacement)
    with pytest.raises(AssertionError, match=error):
        assert_registry(tree)


def test_ct19_rejects_a_removed_row(tree: Path) -> None:
    (tree / ROWS / "C-05.toml").unlink()
    with pytest.raises(AssertionError, match=r"registry ids missing=.*C-5"):
        assert_registry(tree)


def test_ct19_rejects_a_new_certificate_that_owes_its_test(tree: Path) -> None:
    _write(tree, SPEC, "| C-5 | Fixture |\n| C-23 | New |\n### 2.2\n")
    _write(
        tree,
        ROWS + "C-23.toml",
        'id = "C-23"\nname = "New"\nends = true\nrenewed_by = "timer"\nsource = "operator"\nowed = "step 8"\n',
    )
    with pytest.raises(AssertionError, match="C-23: missing clock test"):
        assert_registry(tree)


def test_ct19_rejects_an_invented_maker(tree: Path) -> None:
    other = ROW[ROW.index("[[maker]]") :].replace("::issue", "::invented")
    _write(tree, ROWS + "C-05.toml", ROW + "\n" + other)
    with pytest.raises(AssertionError, match=r"stale issuing sites.*invented"):
        assert_registry(tree)


def test_ct19_checks_each_rust_call_but_skips_the_test_item() -> None:
    code = """
    fn issue() {
        let cert = params.self_signed(&key);
        let another = params.self_signed(&other_key);
        let reader = "sample.signed_by(&not_a_maker)";
        // sample.signed_by(&not_a_maker);
    }

    #[cfg(test)]
    mod tests {
        fn setup() { params.signed_by(&fixture); }
    }

    fn shell_stand_in() {
        Command::new("openssl").args(["req", "-x509"]).output();
    }
    """
    assert issuing_sites(Path("example.rs"), code) == {
        ("issue", "self_signed", 1),
        ("issue", "self_signed", 2),
        ("shell_stand_in", "openssl.req", 1),
    }


def test_ct19_requires_the_second_roles_own_proof(tree: Path) -> None:
    issuer = ISSUER.replace("    return", "    x509.CertificateBuilder()\n    return")
    _write(tree, "dreamference/issuer.py", issuer)
    extra = (
        ROW[ROW.index("[[maker]]") :]
        .replace(
            'role = "fixture leaf"',
            'role = "other leaf"\noccurrence = 2',
        )
        .replace("::test_clock", "::test_other_clock")
    )
    _write(tree, ROWS + "C-05.toml", ROW + "\n" + extra)
    with pytest.raises(AssertionError, match=r"clock test missing.*test_other_clock"):
        assert_registry(tree)
    _write(
        tree, "tests/test_issuer.py", PROOF + "\n" + PROOF.replace("test_clock", "test_other_clock")
    )
    assert_registry(tree)
