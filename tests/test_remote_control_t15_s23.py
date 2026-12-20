"""T15 proof pass, ruling S23: an admin cannot drive another account's host, only watch it.

Uses the end-to-end rig of test_remote_control_t15.py (real gate, real accounts service).
"""

import asyncio

from test_remote_control_t15 import run


def test_an_admin_attaching_without_the_watch_header_drives_nothing_on_the_owners_host(tmp_path):
    async def body(primary, host, server_id):
        _, owner = await primary.attach("owner")
        await owner.call("initialize", {"clientInfo": {"name": "codex_cli_rs", "version": "0"}})
        before = len(host.seen)
        status, admin = await primary.attach("admin")
        assert status == 101
        for ident, method in ((1, "thread/start"), (2, "turn/start"), (3, "command/exec")):
            await admin.link.send({"id": ident, "method": method, "params": {"threadId": "x"}})
        await asyncio.sleep(0.5)
        assert len(host.seen) == before  # the admin's frames never reached the owner's host
        assert primary.audit() == []  # and no watch was recorded

    run(body, tmp_path)


def test_a_refused_watch_writes_no_audit_line_and_reaches_no_host(tmp_path):
    async def body(primary, host, server_id):
        before = len(host.seen)
        assert (await primary.attach("other", watch=server_id))[0] == 403
        assert (await primary.attach("admin", watch="no-such-server"))[0] != 101
        assert len(host.seen) == before
        assert primary.audit() == []

    run(body, tmp_path)
