"""Two updates of the node's service file at once keep both changes (#4347)."""

import threading

from dreamference.node import NodeServiceFile

NODE_ID = "11111111-2222-3333-4444-555555555555"


def test_two_updates_at_once_keep_both_changes(monkeypatch):
    NodeServiceFile.service_path.write_text(
        NodeServiceFile.render(8000, NODE_ID, "0.9.0", "stopped", 3000, 8888, main=True),
        encoding="utf-8",
    )
    real_read = NodeServiceFile.read.__func__
    other_done = threading.Event()
    started = []

    def other() -> None:
        NodeServiceFile.update(web_port=3100)
        other_done.set()

    def read(cls):
        current = real_read(cls)
        if not started:
            # The first writer has read the file; a second one starts now, before it writes.
            started.append(True)
            threading.Thread(target=other, daemon=True).start()
            other_done.wait(timeout=1.0)
        return current

    monkeypatch.setattr(NodeServiceFile, "read", classmethod(read))
    assert NodeServiceFile.update(state="ready") is True
    assert other_done.wait(timeout=5.0)
    monkeypatch.setattr(NodeServiceFile, "read", classmethod(real_read))
    records = NodeServiceFile.read()
    assert records["state"] == "ready"
    assert records["web"] == "3100"


def test_an_update_takes_no_byte_lock_on_windows(monkeypatch):
    # A Windows byte lock is mandatory and would stop the read that follows it (#4347).
    NodeServiceFile.service_path.write_text(
        NodeServiceFile.render(8000, NODE_ID, "0.9.0", "stopped", 3000, 8888, main=True),
        encoding="utf-8",
    )
    monkeypatch.setattr("dreamference.node.node_service_file.sys.platform", "win32")

    def refuse(*_args, **_kwargs):
        raise AssertionError("a byte lock was taken")

    monkeypatch.setattr("dreamference.node.node_service_file.FileLock.lock", refuse)
    assert NodeServiceFile.update(state="ready") is True
    assert NodeServiceFile.read()["state"] == "ready"
