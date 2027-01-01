#!/usr/bin/env python3
"""The TLS-inspecting proxy of `company_site.py`, and the web server outside that it may reach.

The proxy takes CONNECT only. For an allowed name it ends the TLS connection itself, with a
certificate that the company's own authority signed, and opens a second one to the web server, whose
certificate it checks as strictly as Python 3.13 does by default. Any other name gets 403. Each request is one JSON line in its log: the name,
whether it was allowed, and the first line of the request it read inside.
"""

import asyncio
import datetime
import json
import ssl
import sys
from pathlib import Path

from cryptography import x509
from cryptography.hazmat.primitives import hashes, serialization
from cryptography.hazmat.primitives.asymmetric import ec
from cryptography.x509.oid import NameOID

# The web sites outside, and whether the company lets its people reach them.
WEB_SITES = {"allowed.example.test": True, "blocked.example.test": False}
PROXY_PORT = 3128
WEB_PORT = 443
SECONDS = 30


def write_authority(folder: Path, name: str, title: str) -> None:
    """Write NAME-ca.pem, and in NAME.pem a key and a certificate for WEB_SITES that it signed."""
    now = datetime.datetime.now(datetime.UTC)
    authority_key, key = (
        ec.generate_private_key(ec.SECP256R1()),
        ec.generate_private_key(ec.SECP256R1()),
    )
    issuer = x509.Name([x509.NameAttribute(NameOID.COMMON_NAME, title)])
    signer = x509.AuthorityKeyIdentifier.from_issuer_public_key(authority_key.public_key())
    may_sign = x509.KeyUsage(
        key_cert_sign=True,
        crl_sign=True,
        digital_signature=False,
        content_commitment=False,
        key_encipherment=False,
        data_encipherment=False,
        key_agreement=False,
        encipher_only=False,
        decipher_only=False,
    )

    def sign(subject: x509.Name, public_key: ec.EllipticCurvePublicKey, authority: bool) -> bytes:
        certificate = (
            x509.CertificateBuilder()
            .subject_name(subject)
            .issuer_name(issuer)
            .public_key(public_key)
            .serial_number(x509.random_serial_number())
            .not_valid_before(now - datetime.timedelta(hours=1))
            .not_valid_after(now + datetime.timedelta(days=7))
            .add_extension(x509.BasicConstraints(ca=authority, path_length=None), critical=True)
            .add_extension(x509.SubjectKeyIdentifier.from_public_key(public_key), critical=False)
            .add_extension(signer, critical=False)
        )
        if authority:
            certificate = certificate.add_extension(may_sign, critical=True)
        else:
            names = x509.SubjectAlternativeName([x509.DNSName(site) for site in WEB_SITES])
            certificate = certificate.add_extension(names, critical=True)
        signed = certificate.sign(authority_key, hashes.SHA256())
        return signed.public_bytes(serialization.Encoding.PEM)

    (folder / f"{name}-ca.pem").write_bytes(sign(issuer, authority_key.public_key(), True))
    private = key.private_bytes(
        serialization.Encoding.PEM,
        serialization.PrivateFormat.PKCS8,
        serialization.NoEncryption(),
    )
    (folder / f"{name}.pem").write_bytes(private + sign(x509.Name([]), key.public_key(), False))


def server_side(folder: Path, name: str) -> ssl.SSLContext:
    """The TLS settings of a server that shows the certificate in NAME.pem."""
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain(folder / f"{name}.pem")
    return context


async def copy(source: asyncio.StreamReader, target: asyncio.StreamWriter) -> None:
    """Pass bytes on until the source ends, then close the target."""
    try:
        while data := await source.read(1 << 16):
            target.write(data)
            await target.drain()
    finally:
        target.close()


async def serve_proxy(folder: Path, outside: str) -> None:
    """Run the proxy; every allowed name is at the one address outside."""
    company = server_side(folder, "company")
    trust = ssl.create_default_context(cafile=folder / "outside-ca.pem")
    trust.verify_flags |= ssl.VERIFY_X509_STRICT
    log = (folder / "proxy.jsonl").open("a", buffering=1)

    def note(host: str, request: str | None) -> None:
        line = {"host": host, "allowed": request is not None, "request": request}
        log.write(json.dumps(line) + "\n")

    async def inspect(reader: asyncio.StreamReader, writer: asyncio.StreamWriter) -> None:
        head = await asyncio.wait_for(reader.readuntil(b"\r\n\r\n"), SECONDS)
        method, target = head.decode("latin-1").split()[:2]
        host = target.removesuffix(f":{WEB_PORT}")
        if method != "CONNECT" or not WEB_SITES.get(host):
            note(target if method != "CONNECT" else host, None)
            writer.write(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n")
            await writer.drain()
            return
        there = await asyncio.open_connection(outside, WEB_PORT, ssl=trust, server_hostname=host)
        try:
            writer.write(b"HTTP/1.1 200 Connection established\r\n\r\n")
            await writer.start_tls(company)
            request = await asyncio.wait_for(reader.readuntil(b"\r\n"), SECONDS)
            note(host, request.decode("latin-1").strip())
            there[1].write(request)
            await asyncio.gather(copy(reader, there[1]), copy(there[0], writer))
        finally:
            there[1].close()

    async def handle(reader: asyncio.StreamReader, writer: asyncio.StreamWriter) -> None:
        try:
            await inspect(reader, writer)
        except (OSError, EOFError, ValueError, TimeoutError, asyncio.LimitOverrunError) as error:
            sys.stderr.write(f"company_site: proxy: {error}\n")
        finally:
            writer.close()

    await serve(await asyncio.start_server(handle, port=PROXY_PORT))


async def serve_outside(folder: Path) -> None:
    """Run the web server outside: it answers each request with the last part of its path."""

    async def answer(reader: asyncio.StreamReader, writer: asyncio.StreamWriter) -> None:
        try:
            head = await asyncio.wait_for(reader.readuntil(b"\r\n\r\n"), SECONDS)
            body = head.split()[1].rsplit(b"/", 1)[-1] + b" from outside"
            length = b"Content-Length: %d\r\n" % len(body)
            writer.write(b"HTTP/1.1 200 OK\r\nConnection: close\r\n" + length + b"\r\n" + body)
            await writer.drain()
        finally:
            writer.close()

    tls = server_side(folder, "outside")
    await serve(await asyncio.start_server(answer, port=WEB_PORT, ssl=tls))


async def serve(server: asyncio.Server) -> None:
    """Say that the server is ready, then serve until the site ends."""
    print("ready", flush=True)
    async with server:
        await server.serve_forever()


if __name__ == "__main__":
    match sys.argv[1:]:
        case ["proxy", folder, outside]:
            asyncio.run(serve_proxy(Path(folder), outside))
        case ["outside", folder]:
            asyncio.run(serve_outside(Path(folder)))
