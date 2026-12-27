"""The shipped re-check thread ends a signed-in person's session when the provider refuses them.

Fake-tests audit row 91: the runner's own `start()` thread, its own `build()` (a fresh store
connection, links, provider, re-check) and the real revocation, observed from a second
connection to the same database file. Only the provider's transport (the network) and the
clock the schedule reads are supplied by the test.
"""

import threading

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
    rig.provider.refused.add("sub-alice")
    go = threading.Semaphore(0)  # one permit per tick: the thread works only while the test waits
    done = threading.Event()

    class OneTickAtATime(AccountsEnterpriseRecheck):
        def tick(self):
            go.acquire()
            try:
                return super().tick()
            finally:
                done.set()

    monkeypatch.setattr(
        runner_mod,
        "AccountsEnterpriseRecheck",
        lambda links, provider: OneTickAtATime(links, provider, rig.clock),
    )
    logged: list[str] = []
    runner = runner_mod.AccountsEnterpriseRecheckRunner(rig.store, logged.append)
    observer = AccountsStore(rig.path, "primary")  # another connection: what the service sees
    runner.start()
    try:
        # Rollback-journal SQLite lets a reader and a commit exclude each other, so the test reads
        # only between ticks and moves the clock only then: no read meets a commit, no step of
        # the schedule's clock lands inside a provider call (tracker #2310).
        for _ in range(40):
            rig.clock.now += HOUR  # the schedule runs on the test's clock: step over each slot
            go.release()
            assert done.wait(30), f"the thread did not finish a tick: {logged}"
            done.clear()
            if not observer.refresh_token_valid(rig.people["alice"]["refresh"]):
                break
        else:
            raise AssertionError(f"the thread never ended the session: {logged}")
        assert observer.refresh_token_valid(rig.people["bob"]["refresh"])  # not everyone
    finally:
        runner.stop.set()
        go.release()
        runner.thread.join(10)
