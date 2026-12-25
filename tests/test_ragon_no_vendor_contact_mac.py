"""The no-vendor-contact check of the built client on macOS: the sandbox that stands for strace (#2506).

These need no built client: they check the sandbox command the check wraps the client in, and, on
a Mac, that the sandbox really refuses what is not loopback.
"""

import subprocess
import sys
import threading
from http.server import ThreadingHTTPServer

import pytest
from test_ragon_no_vendor_contact import StandIn, on_mac, sandboxed


def test_the_mac_run_is_sandboxed_and_the_linux_run_is_traced():
    """Bug #2506: on a Mac the check needed strace and could not run."""
    assert on_mac("darwin") and not on_mac("linux")
    argv = sandboxed(["ragon", "exec"])
    assert argv[:2] == ["sandbox-exec", "-p"] and argv[-2:] == ["ragon", "exec"]
    assert "(deny network-outbound" in argv[2] and 'remote ip "localhost:*"' in argv[2]


@pytest.mark.skipif(sys.platform != "darwin", reason="the sandbox is macOS's")
def test_the_sandbox_refuses_a_connection_beyond_loopback_so_the_check_can_fail(tmp_path):
    """The control: a curl to a vendor host under the same sandbox is refused; one to loopback is answered."""
    server = ThreadingHTTPServer(("127.0.0.1", 0), StandIn)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    url = f"http://127.0.0.1:{server.server_address[1]}"
    curl = ["curl", "-s", "-o", "/dev/null", "-m", "10"]
    refused = subprocess.run(sandboxed([*curl, "https://example.com/"]), capture_output=True)
    assert refused.returncode != 0
    answered = subprocess.run(sandboxed([*curl, f"{url}/v1/models"]), capture_output=True)
    assert answered.returncode == 0
    server.shutdown()
    server.server_close()
