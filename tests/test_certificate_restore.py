"""The cluster's authority through a backup, half a folder and a cut (CT-1, CT-21).

The root helper's part. Whatever happens, one whole authority is left, with its mark, or a refusal.
"""

import base64
import io
import subprocess
import tarfile
from collections.abc import Callable
from pathlib import Path

import pytest
from certificate_clock import certificate_clock as certificate_clock
from cryptography import x509
from cryptography.hazmat.primitives import hashes, serialization
from cryptography.hazmat.primitives.asymmetric import ec

from dreamference.node.cluster_authority import ClusterAuthority, ClusterAuthorityError
from dreamference.node.node_certificate_receiver import NodeCertificateReceiver
from tests.test_certificate_authority_life import DAY, Cluster, _end, _number, _read
from tests.test_certificate_authority_life import cluster as cluster
from tests.test_cluster_certificates import NODE, OTHER
from tests.test_cluster_certificates import pytestmark as pytestmark

NEW_KEY = NodeCertificateReceiver.new_key
REQUEST = NodeCertificateReceiver.request_for
YEAR = 365 * DAY
# What writes or moves in the helper: each of these can be the last thing a run did.
STEPS = ("mv", "cp", "mkdir", "tar", "sync", "rm", "rmdir")
Files = dict[str, bytes]


def _back_up(cluster: Cluster) -> tuple[str, str]:
    """Returns the backup key and the sealed authority."""
    opener = cluster.folder / "opener"
    if not opener.exists():
        opener.write_bytes(NEW_KEY())
    command = ["openssl", "req", "-x509", "-key", str(opener), "-subj", "/CN=backup"]
    made = subprocess.run(command, capture_output=True, text=True, check=True).stdout
    ClusterAuthority.backup_key(made)
    return opener.read_text(), ClusterAuthority.export()


def _changed(cluster: Cluster, sealed: str, change: Callable[[Files], None]) -> str:
    """The same backup with other files in it, sealed to the same key."""
    opener, plain = cluster.folder / "opener", cluster.folder / "plain.tar"
    start = sealed.index("-----BEGIN CMS-----")
    cms = ["openssl", "cms", "-binary"]
    opened = subprocess.run(
        [*cms, "-decrypt", "-inform", "PEM", "-inkey", str(opener)],
        input=sealed[start:].encode(),
        capture_output=True,
        check=True,
    ).stdout
    with tarfile.open(fileobj=io.BytesIO(opened)) as held:
        files = {item.name: held.extractfile(item).read() for item in held if item.isfile()}
    change(files)
    with tarfile.open(plain, "w") as made:
        for name, data in files.items():
            item = tarfile.TarInfo(name)
            item.size = len(data)
            made.addfile(item, io.BytesIO(data))
    (cluster.folder / "backup.pem").write_bytes(files["backup.pem"])
    command = [*cms, "-encrypt", "-aes-256-gcm", "-outform", "PEM", "-in", str(plain)]
    again = subprocess.run(
        [*command, str(cluster.folder / "backup.pem")], capture_output=True, text=True, check=True
    )
    return sealed[:start] + again.stdout


def _live(ca: Path) -> Files:
    """All that the authority's folder holds, without what was set aside."""
    return {
        str(path.relative_to(ca)): path.read_bytes()
        for path in ca.rglob("*")
        if path.is_file()
        and path.name != "lock"
        and not str(path.relative_to(ca)).startswith(("replaced.", "work."))
    }


def _public(ca: Path) -> ec.EllipticCurvePublicKey:
    """The authority's key, after a look that the certificate beside it is its own."""
    key = serialization.load_pem_private_key((ca / "ca.key").read_bytes(), None).public_key()
    assert x509.load_pem_x509_certificate((ca / "ca.pem").read_bytes()).public_key() == key
    return key


def _revoked(trust: str) -> set[int]:
    return {item.serial_number for item in NodeCertificateReceiver.parse_trust(trust)[1]}


def _serial(leaf: str) -> int:
    return x509.load_pem_x509_certificate(leaf.encode()).serial_number


# ---- the mark of a copied key ---------------------------------------------------------------


def test_a_restored_copied_authority_keeps_its_original_end(cluster):
    """Also in a backup of the restored one, and on a machine with an authority of its own."""
    end = _read(ClusterAuthority.ensure()).end
    (cluster.made.ca / "ca.copied").touch()
    for machine in ("second", "third"):
        backup = _back_up(cluster)
        cluster.move(machine)
        ClusterAuthority.ensure()
        ClusterAuthority.restore(*backup)
        assert (cluster.made.ca / "ca.copied").exists()
    cluster.clock.advance(29 * YEAR)
    assert _read(ClusterAuthority.ensure()).end == end


@pytest.mark.parametrize("state", ["whole", "no certificate"])
def test_a_backup_without_the_mark_never_clears_it(cluster, state):
    """One of an earlier release does not say, or it was made before the key was copied."""
    ClusterAuthority.ensure()
    backup = _back_up(cluster)
    (cluster.made.ca / "ca.copied").touch()
    if state != "whole":
        (cluster.made.ca / "ca.pem").unlink()
    ClusterAuthority.restore(*backup)
    assert (cluster.made.ca / "ca.copied").exists()


def test_a_marked_backup_of_the_authority_that_is_here_marks_it(cluster):
    ClusterAuthority.ensure()
    mark = cluster.made.ca / "ca.copied"
    mark.touch()
    backup = _back_up(cluster)
    mark.unlink()
    ClusterAuthority.restore(*backup)
    assert mark.exists()


# ---- half an authority ----------------------------------------------------------------------

LOST: dict[str, Callable[[Path], object]] = {
    "certificate lost": lambda ca: (ca / "ca.pem").unlink(),
    "certificate empty": lambda ca: (ca / "ca.pem").write_bytes(b""),
    "certificate damaged": lambda ca: (ca / "ca.pem").write_bytes(b"x"),
    "key lost": lambda ca: (ca / "ca.key").unlink(),
    "key empty": lambda ca: (ca / "ca.key").write_bytes(b""),
    "key damaged": lambda ca: (ca / "ca.key").write_bytes(b"x"),
    "both lost": lambda ca: [(ca / name).unlink() for name in ("ca.key", "ca.pem")],
    "index lost": lambda ca: (ca / "index.txt").unlink(),
    "index empty": lambda ca: (ca / "index.txt").write_bytes(b""),
}
SAID = {
    "certificate": "certificate is missing",
    "key": "key is missing",
    "both": "key is missing",
    "index": "database is missing",
}


@pytest.mark.parametrize("marked", [False, True], ids=["", "marked"])
@pytest.mark.parametrize("lost", LOST)
def test_half_an_authority_is_refused_and_its_backup_repairs_it(cluster, lost, marked):
    """It is never signed again: what is lost may be the reason why it must not be."""
    before = ClusterAuthority.sign_node(OTHER, REQUEST(NEW_KEY()))
    after = cluster.sign(NEW_KEY())
    ClusterAuthority.revoke_node(OTHER)
    ca = cluster.made.ca
    if marked:
        (ca / "ca.copied").touch()
    backup = _back_up(cluster)
    trust = ClusterAuthority.revoke_node(NODE)
    LOST[lost](ca)
    half = _live(ca)
    said = "damaged" if "damaged" in lost else SAID[lost.split()[0]]
    for ask in (ClusterAuthority.ensure, lambda: cluster.sign(NEW_KEY())):
        with pytest.raises(ClusterAuthorityError, match=f"{said}.*from the backup"):
            ask()
    assert _live(ca) == half

    restored = ClusterAuthority.restore(*backup)
    assert _read(restored) == _read(trust)
    assert (ca / "ca.copied").exists() == marked
    assert _number(restored) > _number(trust)
    # The later revocation is lost only with the database itself.
    kept = {_serial(before)} if "index" in lost else {_serial(before), _serial(after)}
    assert _revoked(restored) == kept
    assert cluster.refusal(restored, cluster.sign(NEW_KEY())) == ""


def test_a_key_and_a_certificate_that_do_not_belong_together_are_refused(cluster):
    ClusterAuthority.ensure()
    (cluster.made.ca / "ca.key").write_bytes(NEW_KEY())
    with pytest.raises(ClusterAuthorityError, match="from the backup"):
        ClusterAuthority.ensure()


def test_another_authority_does_not_replace_one_that_lost_its_database(cluster):
    """Whether nodes hold its certificates cannot be told any more."""
    ClusterAuthority.ensure()
    backup = _back_up(cluster)
    for lost in (("index.txt",), ("ca.key", "ca.pem")):
        cluster.move("second-" + lost[0])
        cluster.sign(NEW_KEY())
        for name in lost:
            (cluster.made.ca / name).unlink()
        half = _live(cluster.made.ca)
        with pytest.raises(ClusterAuthorityError, match=r"refused|missing"):
            ClusterAuthority.restore(*backup)
        assert _live(cluster.made.ca) == half


def test_a_lost_number_of_the_list_does_not_fall(cluster):
    """A node refuses a list with a lower number than its own."""
    ClusterAuthority.sign_node(NODE, REQUEST(NEW_KEY()))
    before = _restored_number(cluster)
    (cluster.made.ca / "crlnumber").unlink()
    cluster.clock.advance(DAY)
    assert _number(ClusterAuthority.revoke_node(NODE)) > before


@pytest.mark.parametrize("left", ["its number", "its last list", "both"])
def test_an_older_backup_and_a_clock_put_back_do_not_lower_the_number(cluster, left):
    """The time is no help then: what this machine still holds of the lost authority is."""
    ClusterAuthority.sign_node(NODE, REQUEST(NEW_KEY()))
    backup = _back_up(cluster)
    cluster.clock.advance(YEAR)
    cluster.move("restored")
    before = _number(ClusterAuthority.restore(*backup))
    ca = cluster.made.ca
    (ca / "index.txt").unlink()
    if left != "both":
        (ca / {"its number": "crl.pem", "its last list": "crlnumber"}[left]).unlink()
    cluster.clock.advance(-YEAR)
    assert _number(ClusterAuthority.restore(*backup)) > before


def test_a_lost_number_and_a_clock_put_back_do_not_lower_the_number(cluster):
    """Nothing is restored here: the last list alone says how far it was."""
    ClusterAuthority.sign_node(NODE, REQUEST(NEW_KEY()))
    cluster.clock.advance(YEAR)
    before = _restored_number(cluster)
    (cluster.made.ca / "crlnumber").unlink()
    cluster.clock.advance(-YEAR)
    assert _number(ClusterAuthority.revoke_node(NODE)) > before


def _restored_number(cluster: Cluster) -> int:
    """The number after a restore, which starts at the time."""
    backup = _back_up(cluster)
    cluster.move("restored")
    return _number(ClusterAuthority.restore(*backup))


# ---- a run that is cut off ------------------------------------------------------------------


def _cut(cluster: Cluster, step: int, how: str) -> None:
    """Ends the helper at its `step`-th write: killed after it, or refused it by a full disk."""
    act = {
        "killed": f'command {{0}} "$@" || return; [ "$writes" -ne {step} ] || kill -9 $$',
        "full": f'[ "$writes" -ne {step} ] || exit 28; command {{0}} "$@"',
    }[how]
    shims = "".join(
        f"{name}() {{ writes=$((writes + 1)); {act.replace('{0}', name)}; }}\n" for name in STEPS
    )
    text = cluster.made.script.read_text()
    assert text.count("\nca_open() {") == 1
    cluster.made.script.write_text(
        text.replace("\nca_open() {", f"\nwrites=0\n{shims}ca_open() {{")
    )


def _put(ca: Path, files: Files) -> None:
    (ca / "issued").mkdir(parents=True)
    for name, data in files.items():
        (ca / name).write_bytes(data)


@pytest.mark.parametrize("marked", [False, True], ids=["", "marked"])
@pytest.mark.parametrize("how", ["killed", "full"])
@pytest.mark.parametrize("here", ["another", "a part of it"])
def test_an_import_cut_off_at_any_step_leaves_one_whole_authority(cluster, here, how, marked):
    """The next run ends with the old one or the new one, never with the files of both."""
    removed = ClusterAuthority.sign_node(OTHER, REQUEST(NEW_KEY()))
    ClusterAuthority.revoke_node(OTHER)
    if marked:
        (cluster.made.ca / "ca.copied").touch()
    backup = _back_up(cluster)
    new = _public(cluster.made.ca)
    part = _live(cluster.made.ca)
    del part["ca.pem"]
    part.pop("ca.copied", None)
    ended = set()
    for step in range(1, 100):
        cluster.move(f"cut-{step}")
        ca = cluster.made.ca
        if here == "another":
            ClusterAuthority.ensure()
        else:
            _put(ca, part)
        old = _live(ca)
        text = cluster.made.script.read_text()
        _cut(cluster, step, how)
        done = cluster.made.run("import", request="".join(backup))
        cluster.made.script.write_text(text)
        if done.returncode == 0:
            break
        again = cluster.made.run("trust")
        assert not (ca / "import.due").exists()
        if again.returncode == 0 and _public(ca) == new:
            ended.add("new")
            assert (ca / "ca.copied").exists() == marked
            assert _revoked(again.stdout) == {_serial(removed)}
        else:
            ended.add("old")
            assert (again.returncode == 0) == (here == "another"), again.stderr
            assert _live(ca) == old
        # And the restore can be asked for again.
        trust = ClusterAuthority.restore(*backup)
        assert _public(ca) == new and (ca / "ca.copied").exists() == marked
        assert _revoked(trust) == {_serial(removed)}
    assert done.returncode == 0 and ended == {"old", "new"}


@pytest.mark.parametrize("how", ["killed", "full"])
def test_a_first_authority_cut_off_at_any_step_is_made_by_the_next_run(cluster, how):
    for step in range(1, 100):
        cluster.move(f"cut-{step}")
        text = cluster.made.script.read_text()
        _cut(cluster, step, how)
        done = cluster.made.run("init")
        cluster.made.script.write_text(text)
        if done.returncode == 0:
            break
        trust = ClusterAuthority.ensure()
        _public(cluster.made.ca)
        assert cluster.refusal(trust, cluster.sign(NEW_KEY())) == ""
    assert done.returncode == 0 and step > 5


# ---- a damaged backup -----------------------------------------------------------------------


def _serial_as_path(files: Files) -> None:
    (name,) = (name for name in files if name.startswith("issued/"))
    files["index.txt"] = files["index.txt"].replace(Path(name).stem.encode(), b"../backup")


def _other_certificate(files: Files) -> None:
    (name,) = (name for name in files if name.startswith("issued/"))
    files[name] = files["ca.pem"]


def _foreign_certificate(files: Files) -> None:
    """The same serial, names and dates, signed by another authority of the same name."""
    (name,) = (name for name in files if name.startswith("issued/"))
    own = x509.load_pem_x509_certificate(files[name])
    made = (
        x509.CertificateBuilder()
        .serial_number(own.serial_number)
        .subject_name(own.subject)
        .issuer_name(own.issuer)
        .not_valid_before(own.not_valid_before_utc)
        .not_valid_after(own.not_valid_after_utc)
        .public_key(own.public_key())
        .sign(ec.generate_private_key(ec.SECP256R1()), hashes.SHA256())
    )
    files[name] = made.public_bytes(serialization.Encoding.PEM)


def _no_certificate(files: Files) -> None:
    (name,) = (name for name in files if name.startswith("issued/"))
    del files[name]


def _foreign_public_key(files: Files) -> None:
    """A key file that names the certificate's public key, with another private one."""
    encoding = serialization.Encoding
    made = ec.generate_private_key(ec.SECP256R1())
    own = x509.load_pem_x509_certificate(files["ca.pem"]).public_key()
    shown, other = (
        key.public_bytes(encoding.X962, serialization.PublicFormat.UncompressedPoint)
        for key in (own, made.public_key())
    )
    plain = made.private_bytes(
        encoding.DER,
        serialization.PrivateFormat.TraditionalOpenSSL,
        serialization.NoEncryption(),
    )
    assert plain.count(other) == 1
    body = base64.encodebytes(plain.replace(other, shown)).decode()
    files["ca.key"] = (
        f"-----BEGIN EC PRIVATE KEY-----\n{body}-----END EC PRIVATE KEY-----\n".encode()
    )


DAMAGE: dict[str, Callable[[Files], object]] = {
    "serial is a path": _serial_as_path,
    "row cut short": lambda files: files.update({"index.txt": files["index.txt"][:-40]}),
    "row of no kind": lambda files: files.update({"index.txt": b"X" + files["index.txt"][1:]}),
    "date of no kind": lambda files: files.update(
        {"index.txt": files["index.txt"].replace(b"Z\t", b"?\t", 1)}
    ),
    "revoked one missing": _no_certificate,
    "revoked one is another": _other_certificate,
    "revoked one of another authority": _foreign_certificate,
    "number too long": lambda files: files.update({"crlnumber": b"01" * 7 + b"\n"}),
    "number of no kind": lambda files: files.update({"crlnumber": b"x1\n"}),
    "number empty": lambda files: files.update({"crlnumber": b""}),
    "another key": lambda files: files.update({"ca.key": NEW_KEY()}),
    "a key with a foreign public half": _foreign_public_key,
}


@pytest.mark.parametrize("damage", DAMAGE)
def test_a_damaged_backup_is_refused_and_the_authority_here_stays(cluster, damage):
    """Checked where it was unpacked, before anything here moves."""
    ClusterAuthority.sign_node(NODE, REQUEST(NEW_KEY()))
    ClusterAuthority.revoke_node(NODE)
    opener, sealed = _back_up(cluster)
    bad = _changed(cluster, sealed, DAMAGE[damage])
    good = _changed(cluster, sealed, lambda files: None)
    # The reason shows which check it was: a path must be refused before it is opened.
    said = {
        "revoked": "a revoked certificate",
        "number": "the number of its list",
        "a": "do not fit",
        "another": "do not fit",
    }
    cluster.move("second")
    ClusterAuthority.ensure()
    here = _live(cluster.made.ca)
    for ask in (ClusterAuthority.check_import, ClusterAuthority.restore):
        with pytest.raises(
            ClusterAuthorityError, match=f"damaged: .*{said.get(damage.split()[0], 'its index')}"
        ):
            ask(opener, bad)
        assert _live(cluster.made.ca) == here
        assert not list(cluster.made.ca.glob("replaced.*"))
    ClusterAuthority.restore(opener, good)


# ---- a certificate from a clock that was ahead ----------------------------------------------


@pytest.mark.parametrize("ahead", [3 * YEAR, 28 * YEAR, 40 * YEAR], ids=["3", "28", "40"])
def test_a_certificate_signed_while_the_clock_was_ahead_never_outlives_its_signer(cluster, ahead):
    """Refused until the day it starts; on that day the authority is a later one."""
    ClusterAuthority.ensure()
    cluster.clock.advance(ahead)
    leaf = cluster.sign(NEW_KEY())
    cluster.clock.advance(-ahead)
    for _ in range(ahead // YEAR):
        trust = ClusterAuthority.ensure()
        assert "not yet valid" in cluster.refusal(trust, leaf)
        cluster.clock.advance(YEAR)
    for days in (0, 400, 423):
        cluster.clock.advance(days * DAY)
        trust = ClusterAuthority.ensure()
        assert cluster.refusal(trust, leaf) == ""
        assert _read(trust).end > _end(leaf)


@pytest.mark.parametrize("state", ["here", "restored"])
def test_an_authority_never_ends_before_a_certificate_that_is_out(cluster, state):
    """A clock that is 40 years ahead and then only partly put back: 30 years are too few."""
    ClusterAuthority.ensure()
    backup = _back_up(cluster)
    cluster.clock.advance(40 * YEAR)
    leaf = cluster.sign(NEW_KEY())
    cluster.clock.advance(-29 * YEAR)
    if state == "restored":
        # The backup's authority is good for 19 more years, the leaf in the index for 31.
        (cluster.made.ca / "ca.pem").unlink()
        ClusterAuthority.restore(*backup)
    trust = ClusterAuthority.ensure()
    assert _read(trust).end >= _end(leaf)
    assert ClusterAuthority.ensure() == trust
    # Nobody asks for the trust again until the leaf's last day.
    cluster.clock.advance(29 * YEAR + 824 * DAY)
    assert cluster.refusal(trust, leaf) == ""


def test_a_restored_ten_year_authority_is_issued_again_for_a_certificate_of_2041(cluster):
    """The index writes an end before 2050 with two digits for the year."""
    with cluster.earlier_helper("'30 years'", "'3650 days'"):
        ClusterAuthority.ensure()
    backup = _back_up(cluster)
    cluster.clock.advance(9 * YEAR)
    leaf = cluster.sign(NEW_KEY())
    cluster.clock.advance(-8 * YEAR)
    (cluster.made.ca / "ca.pem").unlink()
    ClusterAuthority.restore(*backup)
    assert _read(ClusterAuthority.ensure()).end >= _end(leaf)


def test_a_revoked_certificate_does_not_make_an_authority_longer(cluster):
    ClusterAuthority.ensure()
    cluster.clock.advance(40 * YEAR)
    leaf = cluster.sign(NEW_KEY())
    ClusterAuthority.revoke_node(NODE)
    cluster.clock.advance(-29 * YEAR)
    assert _read(ClusterAuthority.ensure()).end < _end(leaf)
