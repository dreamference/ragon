"""Disposable stand-ins for signer process boundaries."""

import base64
import os
import socket
import subprocess
import sys
from pathlib import Path


def openssl(*args, data=None):
    """Use the host tool only on generated fixtures, keeping diagnostics private."""
    return subprocess.check_output(
        [os.environ["TEST_OPENSSL"], *args], input=data, stderr=subprocess.DEVNULL
    )


def platform(mode, payload, signature):
    """Check password, key possession and the independent trust input."""
    secret = os.environ["RIGHTS_KEY"].encode()
    cert = os.environ.get("RIGHTS_CERTIFICATE", "").encode()
    if os.environ.get("RIGHTS_ARCHIVE") == "pkcs12":
        extracted = openssl(
            "pkcs12", "-nodes", "-passin", "env:RIGHTS_PASSWORD", data=base64.b64decode(secret)
        )
        cert = extracted[extracted.index(b"-----BEGIN CERTIFICATE-----") :]
        cert = cert.split(b"-----END CERTIFICATE-----")[0] + b"-----END CERTIFICATE-----\n"
        secret = extracted[extracted.index(b"-----BEGIN PRIVATE KEY-----") :]
    if mode == "sign":
        assert Path(payload).stat().st_size > 0
        if os.environ["RIGHTS_PROBE"] == "jetbrains":
            from zipfile import is_zipfile

            assert is_zipfile(payload)
        key = openssl("pkey", "-passin", "env:RIGHTS_PASSWORD", data=secret)
        Path(signature).write_bytes(
            openssl("dgst", "-sha256", "-sign", "/dev/stdin", payload, data=key)
        )
        return 0
    assert mode == "verify"
    assert cert == Path(os.environ["RIGHTS_TRUST"]).read_bytes()
    if team := os.environ.get("RIGHTS_TEAM"):
        subject = openssl("x509", "-noout", "-subject", "-nameopt", "RFC2253", data=cert)
        assert f"OU={team}".encode() in subject
    public = openssl("x509", "-pubkey", "-noout", data=cert)
    openssl(
        "dgst", "-sha256", "-verify", "/dev/stdin", "-signature", signature, payload, data=public
    )
    return 0


def main():
    """Trace operations and allow the tests to pause after a real fixture write."""
    args = sys.argv[1:]
    ssh = Path(sys.argv[0]).name == "ssh-keygen"
    mode = args[args.index("-Y") + 1] if ssh else args[0]
    signature = Path(args[-1])
    kind = args[args.index("-n") + 1] if ssh else os.environ["RIGHTS_PROBE"]
    if ssh and mode == "sign":
        signature = Path(str(signature) + ".sig")
    with Path(os.environ["TEST_TRACE"]).open("a") as stream:
        stream.write(f"{mode}:{kind} {signature.parent} {os.getpid()}\n")
    code = subprocess.call([os.environ["TEST_SSH"], *args]) if ssh else platform(*args)
    if code or mode != "sign":
        return code
    if os.environ.get("TEST_NOISY"):
        key = os.environ["RELEASE_SIGNING_KEY"]
        print(key, flush=True)
        print(key, file=sys.stderr, flush=True)
        return 1
    if os.environ.get("TEST_LOCK"):
        signature.parent.chmod(0o500)
    if endpoint := os.environ.get("TEST_PAUSE"):
        with socket.socket(socket.AF_UNIX) as control:
            control.settimeout(8)
            control.connect(endpoint)
            if os.environ.get("TEST_CLOSE"):
                os.closerange(3, control.fileno())
                os.closerange(control.fileno() + 1, 256)
            control.sendall(b"!")
            control.recv(1)
    return 0


if __name__ == "__main__":
    sys.exit(main())
