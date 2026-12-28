"""A task from another machine authenticates to an enforcing gate with the key its sandbox gets.

Row 95 of the fake-tests audit: the real service-key provisioning, the real sandbox command line
`NightShiftTaskRun.remote_sandbox` builds and the real gate in front of a real accounts service.
The key is read out of what bubblewrap itself reads, its `--setenv` words and the descriptor of
its `--args`, so dropping the credential setup from the sandbox makes the call fail with 401.
"""

import os
import sys
import time

import pytest
from test_model_gate_auth import call, enforce, live  # noqa: F401 - the live-gate fixture
from test_night_shift import setup  # noqa: F401 - the repository fixture

from dreamference.night_shift import NightShiftSettings, NightShiftTaskRun
from dreamference.node.service_key import KEY_VARIABLE, ServiceKey


def sandbox_environment(setup):  # noqa: F811
    task = {
        "id": "20151001-0100-f00",
        "repo": str(setup["repo"]),
        "base": "a" * 40,
        "task": "x",
        "remote": {"sender": "1111", "sender_name": "spark-1"},
        "author": {"name": "S", "email": "s@x"},
    }
    run = NightShiftTaskRun(
        setup["night"],
        task,
        NightShiftSettings({}),
        setup["ragon"],
        time.time() + 60,
        model_host="http://127.0.0.1:8000",
    )
    argv = NightShiftTaskRun.__dict__["remote_sandbox"](run, [setup["ragon"], "exec"], {})
    words = list(argv)
    for descriptor in run.sandbox_descriptors:
        assert argv[argv.index("--args") + 1] == str(descriptor)
        with os.fdopen(descriptor, encoding="utf-8") as given:
            words += given.read().split("\0")
    return {words[i + 1]: words[i + 2] for i, word in enumerate(words) if word == "--setenv"}


@pytest.mark.skipif(sys.platform != "linux", reason="bubblewrap is Linux only")
def test_a_remote_task_sandbox_carries_a_key_the_enforcing_gate_accepts(
    live,  # noqa: F811
    setup,  # noqa: F811
    tmp_path,
    monkeypatch,
):
    monkeypatch.setenv("HOME", str(tmp_path / "home"))
    monkeypatch.delenv(KEY_VARIABLE, raising=False)
    assert ServiceKey.provision(live["store"], "node-test-1")
    enforce(live, True)
    variables = sandbox_environment(setup)
    assert variables.get(KEY_VARIABLE, "").startswith("sk-ragon-")
    status, _body, _headers = call(live, {"Authorization": f"Bearer {variables[KEY_VARIABLE]}"})
    assert status == 200
    assert call(live)[0] == 401  # the positive control: the same route refuses no credential
    ServiceKey.path().unlink()
    assert KEY_VARIABLE not in sandbox_environment(setup)
