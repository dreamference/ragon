"""Private node certificates still renew using the installed command in air-gapped mode."""

import socket
import sys
from datetime import timedelta

import pytest

from tests.test_certificate_clock_node import (
    _admin,
    verify,
)
from tests.test_certificate_clock_node import (
    certificate_clock as certificate_clock,
)
from tests.test_certificate_clock_node import (
    issuer_clock as issuer_clock,
)
from tests.test_certificate_clock_node import (
    scheduled_node as scheduled_node,
)


@pytest.mark.skipif(sys.platform != "linux", reason="systemd timer on Linux")
def test_airgapped_boot_renews_private_node_leaf(scheduled_node, monkeypatch, capsys):
    def offline(*_args, **_kwargs):
        pytest.fail("Private certificate renewal contacted the network")

    monkeypatch.setenv("DREAMFERENCE_RAGON_AIRGAPPED", "on")
    monkeypatch.setattr(socket.socket, "connect", offline)
    monkeypatch.setattr(socket, "getaddrinfo", offline)
    clock, _folder, _gate, staged, old, timer, arguments = scheduled_node
    assert "OnBootSec=1s" in timer
    clock.advance(timedelta(days=826))
    assert verify(clock, staged, leaf=old).returncode != 0
    assert _admin(*arguments) == 0
    output = capsys.readouterr().out
    assert "Air-gapped mode" in output
    assert "Node HTTPS certificate: renewed" in output
    result = verify(clock, staged)
    assert result.returncode == 0, result.stderr
