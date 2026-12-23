"""Runs the provider re-check beside the accounts service (spec §4.2).

The service answers one request at a time on its main thread; the re-check has its own thread,
its own connection to the same account store and its own provider client, so a slow provider
never delays a sign-in. It wakes every few seconds, asks the schedule what is due and survives a
restart: its rounds are in the store.
"""

import threading
from collections.abc import Callable
from typing import Final

from dreamference.accounts.accounts_enterprise_flow import AccountsEnterpriseFlow
from dreamference.accounts.accounts_enterprise_http import EnterpriseHttp
from dreamference.accounts.accounts_enterprise_links import AccountsEnterpriseLinks
from dreamference.accounts.accounts_enterprise_provider import EnterpriseProvider
from dreamference.accounts.accounts_enterprise_recheck import AccountsEnterpriseRecheck
from dreamference.accounts.accounts_enterprise_store import AccountsEnterpriseStore
from dreamference.accounts.accounts_store import AccountsStore

WAKE_S: Final[float] = 5.0


class AccountsEnterpriseRecheckRunner:
    """The thread that calls `AccountsEnterpriseRecheck.tick` while the service runs."""

    def __init__(self, store: AccountsStore, log: Callable[[str], None]) -> None:
        """Keeps what the thread needs to open its own connection."""
        self.path = store.path
        self.primary_name = store.primary_name
        self.audit_sink = store.audit_sink
        self.log = log
        self.stop = threading.Event()
        self.thread: threading.Thread | None = None

    def start(self) -> None:
        """Starts the thread (a daemon: it never keeps the service alive)."""
        self.thread = threading.Thread(target=self.run, name="enterprise-recheck", daemon=True)
        self.thread.start()

    def build(self) -> AccountsEnterpriseRecheck:
        """The re-check on this thread's own connection."""
        store = AccountsStore(self.path, self.primary_name, audit_sink=self.audit_sink)
        links = AccountsEnterpriseLinks(AccountsEnterpriseStore(store))
        provider = EnterpriseProvider(EnterpriseHttp(AccountsEnterpriseFlow.airgapped))
        return AccountsEnterpriseRecheck(links, provider)

    def run(self) -> None:
        """Ticks until stopped; a failed tick is logged by its type only and tried again."""
        recheck: AccountsEnterpriseRecheck | None = None
        while not self.stop.wait(WAKE_S):
            try:
                if recheck is None:  # a store busy at startup is retried, never fatal
                    recheck = self.build()
                recheck.tick()
            except Exception as error:  # noqa: BLE001 - the re-check must outlive a bad tick
                self.log(f"enterprise re-check: {type(error).__name__}")
