"""A browser with an old bookmark of a secondary signs in at the primary, which goes away and returns (#6890).

The nodes are tests/live_node.py's, each with its own built `ragon web`. They run in a network namespace of
their own (bubblewrap), where the secondary finds the primary by a real mDNS search and verifies its page over
TLS; no multicast leaves it. Stand-ins: the model, and the program that advertises the primary.
Linux only. Gated like tests/test_accounts_signin_browser.py.
"""

import json
import os
import subprocess
import sys
from contextlib import ExitStack
from pathlib import Path

import pytest

from tests.live_node import REPO, short_folder
from tests.test_accounts_page_browser import REQUIRED, pytestmark  # noqa: F401 - the gate

BWRAP = "/usr/bin/bwrap"


@pytest.fixture
def seen():
    """What each step showed, from secondary_page_session.py in its namespace."""
    if sys.platform != "linux" or not Path(BWRAP).exists():
        message = "needs Linux and bubblewrap"
        pytest.fail(message) if REQUIRED and sys.platform == "linux" else pytest.skip(message)
    # With `--dev` bubblewrap enters a second user namespace, whose processes may not make a network.
    apart = [BWRAP, "--ro-bind", "/", "/", "--dev-bind", "/dev", "/dev", "--proc", "/proc"]
    apart += ["--unshare-user", "--unshare-net", "--unshare-pid", "--unshare-uts"]
    apart += ["--hostname", "ragon-primary", "--cap-add", "CAP_NET_ADMIN", "--die-with-parent"]
    with ExitStack() as stack:
        folder = short_folder(stack)
        name = folder / "hostname"
        name.write_text("ragon-primary\n")
        mine = ["--bind", "/tmp", "/tmp", "--ro-bind", str(name), "/etc/hostname"]
        session = [sys.executable, "-m", "tests.secondary_page_session", str(folder)]
        done = subprocess.run(
            [*apart, *mine, *session],
            cwd=REPO,
            env={**os.environ, "PYTHONPATH": f"{REPO}:{REPO / 'tests'}"},
            capture_output=True,
            text=True,
            timeout=240,
        )
    assert done.returncode == 0, done.stderr[-3000:]
    return json.loads(done.stdout.strip().splitlines()[-1])


def test_a_secondary_hands_the_browser_on_to_its_primary_before_and_after_an_absence(seen):
    primary = seen["primary"]
    status, location, said = seen["handed on"]
    assert (status, location) == (307, primary), said
    assert seen["first visit"]["url"].startswith(primary) and seen["first visit"]["form"]
    assert seen["signed in"]["composer"] and not seen["signed in"]["form"], seen["signed in"]
    assert seen["me"]["username"] == "alice"
    assert seen["asked"]["answers"] == ["done"], seen["asked"]

    status, location, said = seen["primary away"]
    assert status == 503 and location is None, said
    away = seen["visit while away"]
    assert away["status"] == 503 and not away["form"] and not away["composer"]
    assert "cannot be found" in away["text"]

    status, location, _ = seen["handed on again"]
    assert (status, location) == (307, primary)
    after = seen["visit after"]
    assert after["url"].startswith(primary) and after["composer"] and not after["form"], after
    assert seen["me after"] == seen["me"], "another person after the return"
    assert seen["asked after"]["answers"][-1] == "done", seen["asked after"]
    both = ["asked by way of the secondary", "asked after the return"]
    assert seen["read"] == [both, []], "the secondary's model answered"
