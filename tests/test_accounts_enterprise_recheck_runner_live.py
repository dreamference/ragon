"""The shipped re-check thread ends a signed-in person's session when the provider refuses them.

Fake-tests audit row 91: the runner's own `start()` thread, its own `build()` (a fresh store
connection, links, provider, re-check) and the real revocation, observed from a second
connection to the same database file. Only the provider's transport (the network) and the
clock the schedule reads are supplied by the test.
"""

import time

import pytest
from test_accounts_enterprise_recheck import HOUR, Rig

from dreamference.accounts import accounts_enterprise_recheck_runner as runner_mod
from dreamference.accounts.accounts_enterprise_provider import EnterpriseProvider
from dreamference.accounts.accounts_enterprise_recheck import AccountsEnterpriseRecheck
from dreamference.accounts.accounts_store import AccountsStore


@pytest.fixture
def rig(tmp_path):
    return Rig(tmp_path / "accounts.db")


def test_the_running_thread_revokes_a_refused_persons_session(rig, monkeypatch):
    for name in ("alice", "bob", "carol", "dave"):
        rig.person(name)
    monkeypatch.setattr(runner_mod, "WAKE_S", 0.02)
    monkeypatch.setattr(runner_mod, "EnterpriseHttp", lambda _airgapped: rig.provider)
    monkeypatch.setattr(
        runner_mod, "EnterpriseProvider", lambda http: EnterpriseProvider(http, rig.clock)
    )
    monkeypatch.setattr(
        runner_mod,
        "AccountsEnterpriseRecheck",
        lambda links, provider: AccountsEnterpriseRecheck(links, provider, rig.clock),
    )
    rig.provider.refused.add("sub-alice")
    runner = runner_mod.AccountsEnterpriseRecheckRunner(rig.store, [].append)
    observer = AccountsStore(rig.path, "primary")  # another connection: what the service sees
    runner.start()
    try:
        deadline = time.monotonic() + 20
        while observer.refresh_token_valid(rig.people["alice"]["refresh"]):
            assert time.monotonic() < deadline, "the thread never ended the session"
            rig.clock.now += HOUR  # the schedule runs on the test's clock: step over each slot
            time.sleep(0.02)
        assert observer.refresh_token_valid(rig.people["bob"]["refresh"])  # not everyone
    finally:
        runner.stop.set()
        runner.thread.join(10)
