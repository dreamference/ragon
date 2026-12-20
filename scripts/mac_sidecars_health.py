#!/usr/bin/env python3
"""Starts the packed Mac engine tarball's three sidecar daemons as the current user and asks each
for its health. The evidence the Mac node's native install needs without root: the produced
artifact's own interpreter, wheels and dreamference package serve search, speech and image search.

    mac_sidecars_health.py TARBALL [--siglip-dir DIR]

DIR holds the SigLIP files as the node's model store names them (text.onnx, vision.onnx,
tokenizer.json); without it the image-search daemon is reported as skipped. Exit 0 only when every
daemon that was started answered `200`. macOS only: the tarball's interpreter is a Mach-O.
"""

from __future__ import annotations

import argparse
import os
import plistlib
import shutil
import socket
import subprocess
import sys
import tarfile
import tempfile
import time
import urllib.request
from pathlib import Path

PORTS = {"searxng": (8888, "/healthz"), "images": (9100, "/health"), "speech": (8100, "/health")}
WAIT_SECONDS = 90


def port_in_use(port: int) -> bool:
    """True when something already listens on the loopback port (a daemon of the node, say)."""
    with socket.socket() as probe:
        probe.settimeout(1)
        return probe.connect_ex(("127.0.0.1", port)) == 0


def serve(root: Path, run: Path, siglip: Path | None) -> int:
    """Runs inside the packed interpreter: starts the daemons and returns the failure count."""
    from dreamference.chat.mac_platform_caps import DEFAULT_CAPS, PlatformCaps
    from dreamference.chat.mac_sidecars import MacSidecars, _prepare_search
    from dreamference.chat.searxng_macos import Layout

    caps = DEFAULT_CAPS if isinstance(DEFAULT_CAPS, PlatformCaps) else PlatformCaps(DEFAULT_CAPS)
    docs = MacSidecars.plists(Layout(root / "sidecars"), caps, run / "data", run / "log")
    (run / "log").mkdir(parents=True, exist_ok=True)
    for name in PORTS:
        (run / "data" / name).mkdir(parents=True, exist_ok=True)
    _prepare_search(run / "data" / "searxng")
    if siglip is not None:
        shutil.copytree(siglip, run / "data" / "images", dirs_exist_ok=True)
    procs: dict[str, subprocess.Popen] = {}
    busy = 0
    for name, raw in docs.items():
        if name == "images" and siglip is None:
            print("images: skipped (no --siglip-dir)")
            continue
        if port_in_use(PORTS[name][0]):
            # a 200 from an already-running daemon would not prove the tarball's own
            print(f"{name}: FAILED port {PORTS[name][0]} is already in use; stop that daemon first")
            busy += 1
            continue
        plist = plistlib.loads(raw)
        env = dict(os.environ, **plist.get("EnvironmentVariables", {}))
        log = (run / "log" / f"{name}.log").open("w")
        procs[name] = subprocess.Popen(
            plist["ProgramArguments"], env=env, stdout=log, stderr=log, cwd=plist.get("WorkingDirectory")
        )
    failures = busy
    for name, process in procs.items():
        port, path = PORTS[name]
        answer, deadline = "no answer", time.time() + WAIT_SECONDS
        while time.time() < deadline and process.poll() is None:
            try:
                with urllib.request.urlopen(f"http://127.0.0.1:{port}{path}", timeout=3) as reply:
                    answer = f"{reply.status} {reply.read(120).decode(errors='replace')}"
                break
            except OSError as exc:
                answer = str(exc)[:80]
                time.sleep(2)
        # the answer counts only while the child we started is still the one running
        ok = answer.startswith("200") and process.poll() is None
        failures += not ok
        print(f"{name}: {'ok' if ok else 'FAILED'} port {port}{path} -> {answer}")
    for process in procs.values():
        process.terminate()
    return failures


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("tarball", type=Path)
    ap.add_argument("--siglip-dir", type=Path)
    args = ap.parse_args(argv)
    if sys.platform != "darwin":
        print("a Mac is needed: the packed interpreter is a Mach-O", file=sys.stderr)
        return 2
    with tempfile.TemporaryDirectory(prefix="ragon-sidecar-health-") as tmp:
        root = Path(tmp) / "root"
        with tarfile.open(args.tarball) as tar:
            tar.extractall(root, filter="data")
        cmd = [
            str(root / "sidecars/python/bin/python3"),
            "-I",
            "-c",
            "import runpy,sys;m=runpy.run_path(sys.argv[1]);"
            "raise SystemExit(m['serve'](*m['unpack'](sys.argv[2:])))",
            __file__,
            str(root),
            str(Path(tmp) / "run"),
            str(args.siglip_dir or ""),
        ]
        return subprocess.run(cmd, check=False).returncode


def unpack(values: list[str]) -> tuple[Path, Path, Path | None]:
    return Path(values[0]), Path(values[1]), Path(values[2]) if values[2] else None


if __name__ == "__main__":
    sys.exit(main())
