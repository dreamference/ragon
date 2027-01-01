"""Enrolment by code: the listener's refusals and the answer's checks, on loopback ports only.

The listener binds an ephemeral loopback port of the test's own; nothing else is reached.
"""

import base64
import datetime
import hashlib
import http.client
import json
import socket
import ssl
import subprocess
import threading
import time
from pathlib import Path

import pytest

import dreamference.remote.remote_certificate_authority as ca_module
from dreamference.remote import RemoteCertificateAuthority, RemoteEnrolment
from dreamference.remote import remote_enrolment as module

CODE = "12345678"
NONCE = "a" * 32


def _good(client="laptop", nonce=NONCE):
    return {"nonce": nonce, "proof": RemoteEnrolment.client_proof(CODE, nonce), "client": client}


class _Listener:
    def __init__(self, port, make_bundle=lambda client: {"setup_key": "K"}, *, minutes=1):
        self.port = port
        self.minted = []
        self.result = {}
        tls, self.pin = RemoteEnrolment.pairing_tls()
        self.client_tls = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
        self.client_tls.check_hostname = False
        self.client_tls.verify_mode = ssl.CERT_NONE

        def mint(client):
            self.minted.append(client)
            return make_bundle(client)

        self.thread = threading.Thread(
            target=lambda: self.result.update(
                outcome=RemoteEnrolment.serve(
                    CODE, mint, port=self.port, minutes=minutes, host="127.0.0.1", tls=tls
                )
            )
        )
        self.thread.start()
        for _ in range(50):
            try:
                socket.create_connection(("127.0.0.1", self.port), timeout=0.2).close()
                break
            except OSError:
                time.sleep(0.1)

    def raw(self, head, body=b"", path="/ragon/enrol", timeout=5):
        """One request with headers exactly as given; returns (status, parsed JSON)."""
        with (
            socket.create_connection(("127.0.0.1", self.port), timeout=timeout) as raw,
            self.client_tls.wrap_socket(raw) as sock,
        ):
            sock.sendall(f"POST {path} HTTP/1.1\r\nHost: x\r\n{head}\r\n".encode() + body)
            response = http.client.HTTPResponse(sock)
            response.begin()
            return response.status, json.loads(response.read())

    def post(self, request, **kwargs):
        body = json.dumps(request).encode()
        return self.raw(f"Content-Length: {len(body)}\r\n", body, **kwargs)

    def finish(self):
        """Ends the listener by spending the code (or the attempts)."""
        if self.thread.is_alive():
            for _ in range(10):
                if not self.thread.is_alive():
                    break
                try:
                    self.post({"nonce": "1" * 32, "proof": "0" * 64})
                except OSError:
                    break
        self.thread.join(10)
        assert not self.thread.is_alive()
        return self.result["outcome"]


def test_protected_pairing_uses_tls_and_issues_the_served_certificate_pin(claim):
    listener = _Listener(claim(), minutes=0.1)
    body = json.dumps(_good()).encode()
    # The fixture verifies the pin from the generated code before sending the proof.
    client = http.client.HTTPSConnection(
        "127.0.0.1", listener.port, timeout=2, context=listener.client_tls
    )
    try:
        client.connect()
        assert client.sock.version() == "TLSv1.3"
        cert_der = client.sock.getpeercert(binary_form=True)
        digest = hashlib.sha256(cert_der).digest()[: module.PIN_BYTES]
        raw_b32 = base64.b32encode(digest).decode().lower().rstrip("=")
        expected_pin = "-".join(
            raw_b32[i : i + module.PIN_GROUP] for i in range(0, len(raw_b32), module.PIN_GROUP)
        )
        assert listener.pin == expected_pin == RemoteEnrolment.certificate_pin(cert_der)
        client.request("POST", "/ragon/enrol", body=body)
        assert client.getresponse().status == 200
    finally:
        client.close()
    assert listener.finish() == "enrolled:laptop"
    assert listener.minted == ["laptop"]


def _post_without_tls(listener, request):
    client = http.client.HTTPConnection("127.0.0.1", listener.port, timeout=5)
    try:
        client.request("POST", "/ragon/enrol", body=json.dumps(request).encode())
        answer = client.getresponse()
        return answer.status, json.loads(answer.read())
    finally:
        client.close()


def test_an_older_client_is_refused_in_plain_words_and_its_code_is_withdrawn(claim):
    listener = _Listener(claim())
    refusal = (426, {"error": module.OLDER_CLIENT_ANSWER})
    assert _post_without_tls(listener, {**_good(), "proof": "0" * 64}) == refusal
    assert listener.thread.is_alive()  # a wrong proof is one attempt, not the end
    assert _post_without_tls(listener, _good()) == refusal
    assert listener.finish() == "older-client"
    assert listener.minted == []


def test_ten_wrong_proofs_without_tls_withdraw_the_code(claim):
    listener = _Listener(claim())
    for _ in range(10):
        assert _post_without_tls(listener, {**_good(), "proof": "0" * 64})[0] == 426
    listener.thread.join(5)
    assert not listener.thread.is_alive()  # before `finish`, which sends wrong proofs of its own
    assert listener.finish() == "withdrawn"
    assert listener.minted == []


# -- the answer


@pytest.mark.parametrize(
    "request_",
    [
        {},
        {"nonce": 5, "proof": "x"},
        {"nonce": NONCE, "proof": ["x"]},
        {"nonce": "a" * 31, "proof": "x"},
        {"nonce": "a" * 33, "proof": "x"},
        {"nonce": "g" * 32, "proof": "x"},
        {"nonce": "A" * 32, "proof": "x"},
    ],
)
def test_a_malformed_enrolment_request_is_refused_not_raised(request_):
    assert RemoteEnrolment.answer(CODE, request_, lambda c: pytest.fail("minted")) is None


@pytest.mark.parametrize("nonce", ["a" * 31, "a" * 33, "g" * 32, "A" * 32, "a" * 31 + " "])
def test_a_malformed_nonce_is_refused_even_with_the_right_proof_for_it(nonce):
    request = {"nonce": nonce, "proof": RemoteEnrolment.client_proof(CODE, nonce)}
    assert RemoteEnrolment.answer(CODE, request, lambda c: pytest.fail("minted")) is None


def test_the_bundle_text_is_canonical_json_with_sorted_keys():
    answer = RemoteEnrolment.answer(CODE, _good(), lambda c: {"b": 1, "a": 2})
    assert answer["bundle"] == '{"a": 2, "b": 1}'
    assert answer["mac"] == RemoteEnrolment.server_mac(CODE, NONCE, answer["bundle"])


def test_the_code_is_always_eight_digits(monkeypatch):
    monkeypatch.setattr(module.secrets, "randbelow", lambda bound: 42)
    assert RemoteEnrolment.new_code() == "00000042"


@pytest.mark.parametrize("address", ["10.1.2.3", "::ffff:10.1.2.3"])
def test_an_overlay_address_is_refused_as_overlay_not_as_public(monkeypatch, address):
    monkeypatch.setattr(module, "OVERLAY_RANGE", module.ipaddress.ip_network("10.0.0.0/8"))
    assert not RemoteEnrolment.lan_address(address)
    assert RemoteEnrolment.lan_address("192.168.1.2")


def test_a_proof_in_capitals_is_accepted_and_a_long_client_name_is_cut():
    request = _good("x" * 100)
    request["proof"] = request["proof"].upper()
    seen = []
    answer = RemoteEnrolment.answer(CODE, request, lambda c: seen.append(c) or {"k": 1})
    assert answer is not None and seen == ["x" * 63]


def test_a_missing_or_odd_client_name_becomes_client():
    seen = []
    for name in (None, "", 7):
        request = _good()
        request["client"] = name
        RemoteEnrolment.answer(CODE, request, lambda c: seen.append(c) or {"k": 1})
    assert seen == ["client", "client", "7"]


def test_a_node_that_cannot_mint_a_key_answers_with_an_error_and_no_bundle():
    answer = RemoteEnrolment.answer(CODE, _good(), lambda c: None)
    assert answer == {"error": "the node could not mint a setup key"}


def test_a_failed_mint_is_a_500_that_is_not_an_enrolment():
    state = {"failures": 0, "outcome": None}
    status, body = RemoteEnrolment.respond(CODE, _good(), lambda c: None, state)
    assert status == 500 and "bundle" not in body
    assert state == {"failures": 0, "outcome": None}, "the code is still good for a retry"


def test_wrong_proofs_count_down_and_the_tenth_withdraws_the_code():
    state = {"failures": 0, "outcome": None}
    bad = {"nonce": NONCE, "proof": "0" * 64}
    lefts = []
    for _ in range(10):
        status, body = RemoteEnrolment.respond(CODE, bad, lambda c: pytest.fail("minted"), state)
        assert status == 401
        lefts.append(body["attempts_left"])
    assert lefts == list(range(9, -1, -1)) and state["outcome"] == "withdrawn"
    status, body = RemoteEnrolment.respond(CODE, bad, lambda c: pytest.fail("minted"), state)
    assert status == 401 and body["attempts_left"] == 0, "never a negative count"


def test_the_outcome_names_the_client_by_one_dns_label_at_most():
    state = {"failures": 0, "outcome": None}
    status, _ = RemoteEnrolment.respond(CODE, _good("x" * 100), lambda c: {"k": 1}, state)
    assert status == 200 and state["outcome"] == "enrolled:" + "x" * module.MAX_LABEL


def test_a_proof_with_letters_outside_ascii_is_one_wrong_attempt_not_a_crash():
    state = {"failures": 0, "outcome": None}
    bad = {"nonce": NONCE, "proof": "é" * 64}
    status, body = RemoteEnrolment.respond(CODE, bad, lambda c: pytest.fail("minted"), state)
    assert status == 401 and body["attempts_left"] == 9


# -- the listener


def test_a_request_for_another_path_is_a_404_and_does_not_count_against_the_code(claim):
    listener = _Listener(claim())
    assert listener.post(_good(), path="/other")[0] == 404
    assert listener.minted == []
    assert listener.post({"nonce": "1" * 32, "proof": "0" * 64})[1]["attempts_left"] == 9
    assert listener.post(_good())[0] == 200
    assert listener.finish() == "enrolled:laptop"


def test_a_request_from_outside_the_lan_is_a_403_and_mints_nothing(claim, monkeypatch):
    monkeypatch.setattr(RemoteEnrolment, "lan_address", classmethod(lambda cls, address: False))
    listener = _Listener(claim())
    status, body = listener.post(_good())
    assert status == 403 and "local network" in body["error"] and listener.minted == []
    monkeypatch.setattr(RemoteEnrolment, "lan_address", classmethod(lambda cls, address: True))
    assert listener.post(_good())[0] == 200
    assert listener.finish() == "enrolled:laptop"


@pytest.mark.parametrize(
    "head, body",
    [
        ("Content-Length: 9\r\n", b"not json!!"),
        ("Content-Length: 5\r\n", b'["x"]'),
        ("Content-Length: banana\r\n", b"{}"),
        ("", b""),
    ],
)
def test_a_body_that_is_not_a_json_object_is_one_wrong_attempt_not_a_crash(claim, head, body):
    listener = _Listener(claim())
    status, answer = listener.raw(head, body)
    assert status == 401 and answer["attempts_left"] == 9
    assert listener.post(_good())[0] == 200, "the listener is still serving"
    assert listener.finish() == "enrolled:laptop"


def test_a_negative_content_length_does_not_lift_the_body_limit(claim):
    listener = _Listener(claim())
    body = json.dumps(_good()).encode().rjust(module.MAX_BODY + 500, b" ")
    status, _ = listener.raw("Content-Length: -1\r\n", body)
    assert status == 401 and listener.minted == [], "a body past the cap is not read"
    assert listener.post(_good())[0] == 200
    assert listener.finish() == "enrolled:laptop"


def test_a_body_past_the_limit_is_cut_not_read_whole(claim):
    listener = _Listener(claim())
    body = json.dumps(_good()).encode().rjust(module.MAX_BODY + 500, b" ")
    status, _ = listener.raw(f"Content-Length: {len(body)}\r\n", body)
    assert status == 401 and listener.minted == []
    assert listener.post(_good())[0] == 200
    assert listener.finish() == "enrolled:laptop"


def test_a_client_that_connects_and_says_nothing_cannot_hold_the_listener(claim, monkeypatch):
    monkeypatch.setattr(module, "REQUEST_TIMEOUT_S", 0.5)
    listener = _Listener(claim())
    idle = socket.create_connection(("127.0.0.1", listener.port), timeout=5)
    try:
        status, _ = listener.post(_good(), timeout=5)
        assert status == 200
    finally:
        idle.close()
    assert listener.finish() == "enrolled:laptop"


@pytest.mark.xfail(strict=True, raises=AssertionError, reason="bug #5713: fake clock leaks")
def test_an_unused_code_expires(claim, monkeypatch):
    real_monotonic = time.monotonic
    tls, _ = RemoteEnrolment.pairing_tls()
    clock = iter([0.0, 0.0, 61.0, 61.0, 61.0])
    monkeypatch.setattr(module.time, "monotonic", lambda: next(clock))
    assert (
        RemoteEnrolment.serve(CODE, lambda c: {}, port=0, minutes=1, host="127.0.0.1", tls=tls)
        == "expired"
    )
    assert time.monotonic is real_monotonic, "the expiry clock must stay in the enrolment module"


def _openssl_result(stdout, returncode=0):
    return subprocess.CompletedProcess(None, returncode, stdout=stdout, stderr="")


def test_remote_certificate_authority_expiry_reads_the_certificate_end_date(monkeypatch):
    """`expiry` is the parsed `notAfter` of `openssl x509 -enddate`, with the failures None.

    Every case runs through the mocked `_run`: no openssl, no socket, no clock.
    """
    cases = [
        (
            ("notAfter=Jan  5 10:20:30 2027 GMT\n", 0),
            datetime.datetime(2027, 1, 5, 10, 20, 30, tzinfo=datetime.UTC),
        ),
        (("notAfter=whenever", 0), None),
        (("notAfter=", 0), None),
        (("garbage", 0), None),
        (("", 1), None),
    ]
    for (stdout, returncode), expected in cases:
        monkeypatch.setattr(
            ca_module.RemoteCertificateAuthority,
            "_run",
            classmethod(
                lambda cls, argv, input_text=None, s=stdout, r=returncode: _openssl_result(s, r)
            ),
        )
        assert RemoteCertificateAuthority.expiry(Path("cert.crt")) == expected


def test_the_remote_access_spec_describes_the_pinned_pairing_code():
    """#1655: specs/DREAMFERENCE_RAGON_REMOTE_ACCESS.md names the pinned pairing code, not 8 digits."""
    spec = (
        Path(__file__).resolve().parents[1] / "specs" / "DREAMFERENCE_RAGON_REMOTE_ACCESS.md"
    ).read_text(encoding="utf-8")
    assert "prints an eight-digit code" not in spec
    assert "--code <8 digits>" not in spec
    assert "certificate pin" in spec and "TLS 1.3" in spec
