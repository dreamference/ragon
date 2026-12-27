"""Remote access tells a record that is absent from one that is there and cannot be used (tracker #4929).

Every reader is given each way a file can be unusable. The stand-ins for Cloudflare, lego, the box and
`systemctl` are those of `test_remote_hooks`; nothing touches a network or the machine's units.
"""

import json
import os
from pathlib import Path

import pytest

from dreamference.remote import RemoteSettings

BOX = "remote.example.org"
NODE_ID = "0123456789abcdef"
OVERLAY = f"ragon-{NODE_ID}.netbird.selfhosted"
RECORD = {
    "dns_name": BOX,
    "node_peer": True,
    "overlay_name": OVERLAY,
    "overlay_domain": "netbird.selfhosted",
}
# Each way `remote.json` can be there and not be usable, with a word of the reason that is said.
BROKEN = {
    "cut-off": (json.dumps(RECORD)[:40], "not JSON"),
    "empty": ("", "not JSON"),
    "wrong-type": ("[]", "not a JSON object"),
    "name-is-a-number": ('{"dns_name": 5}', "dns_name"),
    "no-name": ("{}", "dns_name"),
    "nan": (json.dumps({**RECORD, "later": float("nan")}), "NaN"),
    "infinity": (json.dumps({**RECORD, "later": float("inf")}), "Infinity"),
}
needs_a_user = pytest.mark.skipif(
    not hasattr(os, "geteuid") or os.geteuid() == 0,
    reason="root, and a Windows account, read a file whose mode denies it",
)
UNREADABLE = pytest.param("no-right", marks=needs_a_user)
CASES = [*BROKEN, UNREADABLE]


def _break(name: str, case: str, text: str | None = None) -> Path:
    """Puts an unusable file at `name`; `text` is what it held when only the right to read it goes."""
    path = RemoteSettings.path(name)
    if case == "no-right":
        path = RemoteSettings.write_private(name, text or json.dumps(RECORD))
        path.chmod(0)
        return path
    return RemoteSettings.write_private(name, BROKEN[case][0])


def _reason(case: str) -> str:
    return "Permission denied" if case == "no-right" else BROKEN[case][1]


def _held(path: Path) -> bytes:
    """A file's bytes, whatever its mode says."""
    path.chmod(0o600)
    return path.read_bytes()


def _names_it(said: str, name: str, case: str) -> bool:
    return str(RemoteSettings.path(name)) in said and _reason(case) in said


# -- the readers that go on without the record, and say why (tracker #4197) ----------------------------


@pytest.fixture
def node_id(monkeypatch):
    from dreamference.node.node_identity import NodeIdentity

    monkeypatch.setattr(NodeIdentity, "read", lambda *_a, **_k: NODE_ID)
    return NODE_ID


def _advert():
    from dreamference.node.node_advertiser import NodeAdvertiser

    return NodeAdvertiser.remote_name()


def _matrix():
    from dreamference.chat.matrix_homeserver import MatrixHomeserver

    return MatrixHomeserver.overlay_name()


def _pairing():
    from dreamference.node.secondary_pairing import SecondaryPairing

    return SecondaryPairing._overlay_name(NODE_ID) or None


@pytest.mark.parametrize("case", CASES)
@pytest.mark.parametrize("reader", [_advert, _matrix, _pairing])
def test_a_reader_that_goes_on_without_the_record_logs_the_reason(node_id, caplog, reader, case):
    assert reader() is None and not caplog.records, "absent: nothing to say"
    RemoteSettings.write(RECORD)
    assert reader() == OVERLAY and not caplog.records
    _break("remote.json", case)
    assert reader() is None
    assert _names_it(caplog.text, "remote.json", case)


@pytest.mark.parametrize("case", CASES)
def test_the_gate_certificate_keeps_its_overlay_name_while_the_record_is_unusable(
    node_id, tmp_path, monkeypatch, caplog, case
):
    from cryptography import x509

    from dreamference.vllm_server.model_gate_tls import SERVER_CERT, ModelGateTls

    folder = tmp_path / "tls"
    monkeypatch.setattr(ModelGateTls, "directory", classmethod(lambda cls: folder))

    def covered():
        leaf = x509.load_pem_x509_certificate((folder / SERVER_CERT).read_bytes())
        names = leaf.extensions.get_extension_for_class(x509.SubjectAlternativeName).value
        return names.get_values_for_type(x509.DNSName)

    RemoteSettings.write(RECORD)
    ModelGateTls.ensure()
    leaf = (folder / SERVER_CERT).read_bytes()
    assert OVERLAY in covered()
    path = _break("remote.json", case)
    ModelGateTls.ensure()
    assert (folder / SERVER_CERT).read_bytes() == leaf, "not issued again without the name"
    assert _names_it(caplog.text, "remote.json", case)
    path.unlink()
    ModelGateTls.ensure()
    assert OVERLAY not in covered(), "absent: the name goes"


@pytest.mark.parametrize("case", CASES)
def test_the_egress_audit_logs_why_it_cannot_name_the_box(monkeypatch, caplog, case):
    from dreamference.audit.egress_audit import REMOTE_TUNNEL_UNIT, EgressAudit

    monkeypatch.setattr("shutil.which", lambda name, *_a, **_k: f"/usr/bin/{name}")
    monkeypatch.setattr(
        EgressAudit,
        "_unit_enabled",
        classmethod(lambda cls, unit, **_k: unit == REMOTE_TUNNEL_UNIT),
    )
    monkeypatch.setattr(EgressAudit, "_bridge_exceptions", classmethod(lambda cls: []))
    _break("remote.json", case)
    lines = EgressAudit.declared_exceptions()
    assert any(line.startswith("Remote access enabled") for line in lines)
    assert _names_it(caplog.text, "remote.json", case)


@pytest.mark.parametrize("case", CASES)
@pytest.mark.parametrize("report", ["remote_status_report", "remote_peers_report"])
def test_the_admin_reports_do_not_call_an_unusable_record_not_set_up(report, case):
    from dreamference.admin.runner import AdminRunner

    absent = getattr(AdminRunner, report)({})
    assert absent["summary"] == "Remote access is not set up."
    _break("remote.json", case)
    answer = getattr(AdminRunner, report)({})
    assert answer["ok"] is False and _names_it(answer["summary"], "remote.json", case)


@pytest.mark.parametrize("case", CASES)
def test_the_status_row_names_the_unusable_record(case):
    from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController

    assert DreamferenceCLIController._remote_access_status() == ""
    _break("remote.json", case)
    assert _names_it(DreamferenceCLIController._remote_access_status(), "remote.json", case)
