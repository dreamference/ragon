"""Every EC key a node makes with `openssl` names its curve, and SHA-256 signs it (ragon-tracker #1488).

macOS's own openssl (LibreSSL) writes the curve's numbers unless it is asked for the name, and signs a
request with SHA-1 unless it is asked for more; OpenSSL refuses both. A stand-in `openssl` first on PATH
does the same here: it runs the real one, with the explicit encoding and SHA-1 unless the caller asked
otherwise, and like LibreSSL it takes the wish for the name only after the curve. As LibreSSL 2.8.3
(macOS 12.3) it also refuses `-addext` and the curve as a `-pkeyopt` (ragon-tracker #1538).
"""

import logging
import os
import re
import shutil
import subprocess
from pathlib import Path

import pytest

from dreamference.chat.matrix_certificate_authority import MatrixCertificateAuthority
from dreamference.remote import RemoteAccess, RemoteCertificateAuthority

ROOT = Path(__file__).resolve().parents[1]
BOX = "remote.example.org"
NAME = "ragon-0b6f3f6e.netbird.selfhosted"
CURVE = re.compile(r"ec_paramgen_curve:[\w-]+|\"ecparam\",\s*\"-name\",\s*\"\w+\"")
NAMED = "ec_param_enc:named_curve"
ASKED = re.compile(rf"{NAMED}|\"-param_enc\",\s*\"named_curve\"")
# Runs only as root on a Linux cluster member, whose openssl is OpenSSL.
LINUX_ONLY = {"dreamference/vllm_server/host_root_helper.py"}

needs_openssl = pytest.mark.skipif(
    os.name == "nt" or shutil.which("openssl") is None, reason="needs openssl and a POSIX shell"
)


@pytest.fixture(params=["2.8.3", "3.3.6"])
def libre(request, tmp_path, monkeypatch):
    """Puts the stand-in for this LibreSSL first on PATH, with a scratch home."""
    real = shutil.which("openssl")
    folder = tmp_path / "bin"
    folder.mkdir()
    program = folder / "openssl"
    program.write_text(
        f"""#!/bin/sh
old={"1" if request.param == "2.8.3" else ""}
curve= named= sign= digest=
for word in "$@"; do
    case $word in
        -addext) [ ! "$old" ] || {{ echo "unknown option -addext" >&2; exit 1; }} ;;
        ec_paramgen_curve:*)
            [ ! "$old" ] || {{ echo "parameter error \\"$word\\"" >&2; exit 1; }}; curve=1 ;;
        {NAMED}) [ "$curve" ] || {{ echo "parameter error" >&2; exit 1; }}; named=1 ;;
        -req) sign=1 ;;
        -sha256) digest=1 ;;
    esac
done
if [ "$curve" ] && [ ! "$named" ]; then set -- "$@" -pkeyopt ec_param_enc:explicit; fi
if [ "$sign" ] && [ ! "$digest" ]; then set -- "$@" -sha1; fi
exec {real} "$@"
""",
        encoding="utf-8",
    )
    program.chmod(0o755)
    monkeypatch.setenv("HOME", str(tmp_path))
    monkeypatch.setenv("PATH", f"{folder}{os.pathsep}{os.environ['PATH']}")


def _names_its_curve(path: Path, kind: str) -> bool:
    shown = subprocess.run(
        ["openssl", kind, "-in", str(path), "-noout", "-text"],
        capture_output=True,
        text=True,
        check=True,
    ).stdout
    assert ("prime256v1" in shown) != ("Prime:" in shown), shown
    return "prime256v1" in shown


def _digest(certificate: Path) -> str:
    parsed = RemoteCertificateAuthority.read_certificate(certificate)
    return parsed.signature_hash_algorithm.name


@needs_openssl
@pytest.mark.usefixtures("libre")
@pytest.mark.parametrize("authority", [RemoteCertificateAuthority, MatrixCertificateAuthority])
def test_the_ca_and_its_certificates_name_their_curve(authority, caplog):
    if authority is MatrixCertificateAuthority:
        issued = authority.ensure_certificate("matrix", [NAME])
    else:
        assert authority.ensure([BOX])
        issued = authority.issue("control-plane", [BOX])
    assert issued is not None
    for certificate, key in (issued, (authority.ca_certificate(), authority.ca_key())):
        assert _names_its_curve(certificate, "x509")
        assert _names_its_curve(key, "pkey")
        assert not authority.spells_out_its_curve(certificate)
        assert _digest(certificate) == "sha256"
    assert not caplog.records


def _sources():
    for folder in ("dreamference", "ragon-rs"):
        for path in sorted((ROOT / folder).rglob("*")):
            code = path.suffix in {".py", ".rs", ".mjs", ".js", ".sh"} and path.is_file()
            if code and "node_modules" not in path.parts:
                yield path.relative_to(ROOT).as_posix(), path.read_text(encoding="utf-8")


def _comment(text: str, at: int) -> bool:
    return text[text.rfind("\n", 0, at) + 1 :].lstrip().startswith("//")


def test_every_openssl_call_that_makes_an_ec_key_asks_for_the_name():
    calls = {
        f"{name}:{text.count(chr(10), 0, match.start()) + 1}": text[match.end() : match.end() + 60]
        for name, text in _sources()
        if name not in LINUX_ONLY
        for match in CURVE.finditer(text)
        if not _comment(text, match.start())
    }
    assert len(calls) >= 5, "the search finds the known calls"
    wrong = [place for place, rest in calls.items() if not ASKED.search(rest)]
    assert not wrong, f"ask for {NAMED} after the curve"


def _old(monkeypatch, make):
    """Makes certificates as a version before the fix did: with the curve's numbers in the key."""
    module = "dreamference.remote.remote_certificate_authority.NEW_EC_KEY"
    old = ("openssl", "ecparam", "-name", "prime256v1", "-genkey", "-noout")
    with monkeypatch.context() as before:
        before.setattr(module, (*old, "-param_enc", "explicit"))
        return make()


@needs_openssl
@pytest.mark.usefixtures("libre")
def test_setup_keeps_an_old_ca_that_spells_out_its_curve_and_says_how_to_renew_it(
    monkeypatch, capsys
):
    authority = RemoteCertificateAuthority
    assert _old(monkeypatch, lambda: authority.ensure([BOX]))
    assert authority.spells_out_its_curve(authority.ca_certificate())
    before = authority.ca_certificate().read_bytes(), authority.ca_key().read_bytes()

    assert RemoteAccess._stage_certificates({"dns_name": BOX})
    assert f"`ragon-admin remote setup {BOX} --narrow-ca`" in capsys.readouterr().out
    assert (authority.ca_certificate().read_bytes(), authority.ca_key().read_bytes()) == before

    assert RemoteAccess._stage_certificates({"dns_name": BOX, "narrow_ca": True})
    assert "every enrolled client must join again" in capsys.readouterr().out
    assert _names_its_curve(authority.ca_certificate(), "x509")

    assert RemoteAccess._stage_certificates({"dns_name": BOX})
    assert "--narrow-ca" not in capsys.readouterr().out


@needs_openssl
@pytest.mark.usefixtures("libre")
def test_the_matrix_setup_says_how_to_renew_old_certificates_and_the_way_works(monkeypatch, caplog):
    authority = MatrixCertificateAuthority
    certificate, _ = _old(monkeypatch, lambda: authority.ensure_certificate("matrix", [NAME]))
    before = authority.ca_certificate().read_bytes()
    caplog.clear()
    with caplog.at_level(logging.WARNING):
        assert authority.ensure_certificate("matrix", [NAME])
    assert f"remove {authority.ca_certificate()}, run this again" in caplog.text
    assert authority.ca_certificate().read_bytes() == before

    authority.ca_certificate().unlink()
    caplog.clear()
    assert authority.ensure_certificate("matrix", [NAME])
    assert _names_its_curve(authority.ca_certificate(), "x509")
    assert _names_its_curve(certificate, "x509")
    assert not caplog.records


@needs_openssl
@pytest.mark.usefixtures("libre")
def test_a_server_certificate_signed_with_sha1_is_issued_again(monkeypatch):
    authority = MatrixCertificateAuthority
    run = authority._run
    with monkeypatch.context() as before:
        before.setattr(
            authority,
            "_run",
            lambda command, *text: run([word for word in command if word != "-sha256"], *text),
        )
        certificate, _ = authority.ensure_certificate("matrix", [NAME])
    assert _digest(certificate) == "sha1"
    ca = authority.ca_certificate().read_bytes()

    assert authority.ensure_certificate("matrix", [NAME])
    assert _digest(certificate) == "sha256"
    assert authority.ca_certificate().read_bytes() == ca

    issued = certificate.read_bytes()
    assert authority.ensure_certificate("matrix", [NAME])
    assert certificate.read_bytes() == issued, "a good one is kept"
