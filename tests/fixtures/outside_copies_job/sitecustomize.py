"""Supply only named fixture replies to F26's actual fetch and check commands."""

import os
import subprocess
import sys
import urllib.error
import urllib.parse
import urllib.request
from pathlib import Path

HOST = Path(os.environ["FAKE_HOST"])


def reply(self, request, *args, **kwargs):
    url = urllib.parse.urlsplit(request.full_url)
    name = url.path.removeprefix("/")
    assert url.netloc == "packages.invalid" and name.isidentifier()
    with (HOST / "requests").open("a") as log:
        log.write(name + "\n")
    if os.environ.get("FAKE_OBSERVE_PREVIOUS") == name:
        command = [
            sys.executable,
            "scripts/outside_copies.py",
            "check",
            str(HOST / "artifact/copies"),
            name,
        ]
        subprocess.run(command, check=True, capture_output=True, timeout=5)
        (HOST / "reader-observed").write_text(name)
    fixture = HOST / name
    if not fixture.is_file():
        raise urllib.error.HTTPError(request.full_url, 404, "fixture missing", {}, None)
    return fixture.open("rb")


urllib.request.OpenerDirector.open = reply
if (
    (name := os.environ.get("FAKE_CUT_BEFORE_CHECK"))
    and "check" in sys.argv
    and (HOST / "requests").is_file()
    and name in (HOST / "requests").read_text().splitlines()
):
    target = Path(sys.argv[sys.argv.index("check") + 1]) / (name + ".copy")
    if target.is_file():
        target.write_bytes(target.read_bytes()[:-1])
        (HOST / "check-damaged").write_text(name)
