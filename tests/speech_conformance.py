"""Run SC11 speech cases from either client, using only the Python standard library."""

import argparse
import getpass
import os
from http.client import HTTPConnection, HTTPSConnection
from urllib.parse import urlsplit

import sidecar_conformance as sc


def check_web(origin, cases):
    """Send raw recordings through the paired web listener on the given origin."""
    dest = urlsplit(origin)
    if dest.scheme not in ("http", "https") or not dest.hostname or dest.username is not None:
        raise ValueError("supply the paired node's origin")
    if dest.path not in ("", "/") or dest.query or dest.fragment:
        raise ValueError("supply the origin without a path, query or fragment")
    if dest.scheme == "http" and dest.hostname not in (sc.LOOPBACK, "localhost", "::1"):
        raise ValueError("use HTTPS or a loopback port forward for a paired cookie")
    connection = HTTPSConnection if dest.scheme == "https" else HTTPConnection
    cookie = os.getenv("RAGON_VOICE_COOKIE") or getpass.getpass("Paired web cookie (name=value): ")
    if not cookie:
        raise ValueError("a paired web cookie is required")
    for case in cases:
        if "web_media" not in case:
            continue
        fixture = case.get("multipart_audio")
        if fixture in ("wav", "webm"):
            data = sc.DATA.with_name(f"check.{fixture}").read_bytes()
        else:
            data = b"{}" if "body" in case else b""
        client = connection(dest.hostname, dest.port, timeout=300)
        try:
            client.request(
                "POST",
                "/api/transcribe",
                body=data,
                headers={
                    "Content-Type": case["web_media"],
                    "Origin": origin.rstrip("/"),
                    "Cookie": cookie,
                },
            )
            status, body = sc.decode_response(client.getresponse())
        finally:
            client.close()
        expected = case
        if "web_status" in case:
            expected = {
                "name": case["name"],
                "status": case["web_status"],
                "shape": {"error": "str"},
                "error": case["web_error"],
            }
        sc.check_case(status, body, expected)
        print(f"PASS web {case['name']} (HTTP {status})")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    modes = parser.add_mutually_exclusive_group(required=True)
    modes.add_argument("--sidecar", metavar="LOOPBACK_ORIGIN")
    modes.add_argument("--local", action="store_true", help="use the recorded local speech port")
    modes.add_argument("--web", metavar="PAIRED_ORIGIN")
    modes.add_argument("--stand-in", action="store_true")
    args = parser.parse_args()
    speech = sc.load()["sidecars"]["speech"]
    cases = speech["cases"]
    if args.web:
        check_web(args.web, cases)
        return
    node = None
    endpoint = f"http://{sc.LOOPBACK}:{speech['port']}" if args.local else args.sidecar
    if args.stand_in:
        node = sc.StandInPlatform()
        node.start()
        endpoint = node.base("speech")
    try:
        for case in cases:
            status, body = sc.request(endpoint, case)
            sc.check_case(status, body, case)
            print(f"PASS {'stand-in' if node else 'live sidecar'} {case['name']} (HTTP {status})")
    finally:
        if node:
            node.stop()


if __name__ == "__main__":
    main()
