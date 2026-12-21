"""The emergency page's reachability probe answers "not reachable" for any advertised address."""

import pytest

import dreamference.cli.dreamference_cli_controller  # noqa: F401  (loads the cli before the node module)
from dreamference.node.emergency import Emergency, _tcp_open

# A host the name resolver refuses before it connects: a label over 63 characters, an empty label.
BAD_HOSTS = ["a" * 70, "a..b", "bücher" + "x" * 70]


@pytest.mark.parametrize("host", BAD_HOSTS)
def test_a_host_the_resolver_refuses_is_not_reachable_not_a_crash(host):
    assert _tcp_open(host, 8000) is False


def test_status_with_such_a_primary_address_answers_instead_of_crashing():
    emergency = Emergency(
        advertisement=lambda: {"primary": "p", "primary_url": f"https://{'a' * 70}:8000"},
        own_id=lambda: "member",
        model_port=lambda: 1,
        system=lambda: "Linux",
        run=lambda *args, **kwargs: (_ for _ in ()).throw(OSError("no helper")),
    )
    answer = emergency.status()
    assert answer["ok"] is True
    assert answer["primary"]["reachable"] is False
