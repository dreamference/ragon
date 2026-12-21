"""The relay box's generated `haproxy.cfg`, checked by the real `haproxy -c` (audit row 138).

`StandInHaproxy` skips every line it does not model (`timeout`, `log`, `maxconn`, server options),
so a directive the real haproxy rejects passed. Here the real binary parses the generated file.
It runs wherever `haproxy` is on PATH; with `RAGON_REQUIRE_HAPROXY=1` (the CI job that installs the
package) a missing binary fails instead of skipping.
"""

import os
import re
import shutil
import subprocess

import pytest

from dreamference.remote import RemotePublicRoute

HAPROXY = shutil.which("haproxy")
SECRET = "0123456789abcdef" * 4
# The box has the `haproxy` account (the package makes it); a developer machine may not.
# The two summary lines only repeat the specific alerts above them.
NO_ACCOUNT = re.compile(
    r"cannot find (user|group) id for 'haproxy'|Error\(s\) found in configuration|Fatal errors found"
)

pytestmark = pytest.mark.skipif(
    not HAPROXY and not os.environ.get("RAGON_REQUIRE_HAPROXY"),
    reason="haproxy is not installed (CI sets RAGON_REQUIRE_HAPROXY=1)",
)


def _check(tmp_path, text: str) -> list[str]:
    assert HAPROXY, "RAGON_REQUIRE_HAPROXY is set but haproxy is not on PATH"
    path = tmp_path / "haproxy.cfg"
    path.write_text(text)
    result = subprocess.run(
        [HAPROXY, "-c", "-f", str(path)], capture_output=True, text=True, timeout=60, check=False
    )
    return [
        line
        for line in (result.stdout + result.stderr).splitlines()
        if "[ALERT]" in line and not NO_ACCOUNT.search(line)
    ]


@pytest.mark.parametrize("box_log", [True, False])
def test_the_generated_configuration_is_accepted_by_the_real_haproxy(tmp_path, box_log):
    config = RemotePublicRoute.haproxy_config(
        "relay.example.org", "home.example.net", box_log=box_log, route_secret=SECRET
    )
    assert _check(tmp_path, config) == []


def test_the_real_haproxy_rejects_a_garbled_directive_so_the_check_can_fail(tmp_path):
    config = RemotePublicRoute.haproxy_config(
        "relay.example.org", "home.example.net", route_secret=SECRET
    ).replace("timeout connect 10s", "timeout connect GARBAGE_HAPROXY_REJECTS")
    assert any(
        "GARBAGE_HAPROXY_REJECTS" in line or "timeout" in line for line in _check(tmp_path, config)
    )
