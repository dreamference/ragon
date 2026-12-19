"""EgressReservation: release stops at the first uncertain deletion and keeps ownership."""

import json

from dreamference.remote.cloud_task_reservation import EgressReservation


def _res(**kw):
    return EgressReservation("ns1", "veth1", "tbl1", owned=["table", "namespace", "link"], **kw)


def _runner(replies, log):
    def run(argv, _stdin):
        log.append(argv)
        return replies(argv)

    return run


def test_release_deletes_in_reverse_order():
    log = []
    nft = {"nftables": [{"table": {"family": "ip", "name": "tbl1", "handle": 7}}]}
    res = _res()

    def replies(argv):
        return (0, json.dumps(nft)) if argv[:2] == ["nft", "-j"] else (0, "")

    assert res.release(_runner(replies, log)) is True
    deletes = [a for a in log if "delete" in a]
    assert deletes[0] == ["ip", "link", "delete", "veth1"]
    assert deletes[1] == ["ip", "netns", "delete", "ns1"]
    assert deletes[2][:4] == ["nft", "delete", "table", "ip"] and deletes[2][-1] == "7"
    assert res.owned == [] and res.table_handle == 7


def test_failed_delete_with_unreadable_inventory_keeps_ownership():
    res = _res()
    assert res.release(_runner(lambda a: (1, "") if "delete" in a else (1, "boom"), [])) is False
    assert res.owned == ["table", "namespace", "link"]


def test_failed_delete_is_accepted_when_inventory_proves_absence():
    def replies(argv):
        if "delete" in argv:
            return (1, "")
        return (0, json.dumps([{"ifname": "lo"}]))

    res = EgressReservation("ns1", "veth1", "t", owned=["link"])
    assert res.release(_runner(replies, [])) is True


def test_inventory_row_that_may_hide_the_link_is_not_proof():
    for rows in ([{"ifname": "veth1"}], [{"ifname": ""}], [{"other": 1}], {"x": 1}):
        res = EgressReservation("ns1", "veth1", "t", owned=["link"])
        run = _runner(lambda a, r=rows: (1, "") if "delete" in a else (0, json.dumps(r)), [])
        assert res.release(run) is False and res.owned == ["link"]


def test_oversized_or_malformed_inventory_is_uncertain():
    res = EgressReservation("ns1", "veth1", "t", owned=["namespace"])
    assert res.release(_runner(lambda a: (1, "") if "delete" in a else (0, "{" ), [])) is False
    big = " " * (256 * 1024 + 1)
    assert res.release(_runner(lambda a: (1, "") if "delete" in a else (0, big), [])) is False


def test_table_with_a_different_handle_is_not_ours_and_is_not_deleted():
    log = []
    nft = {"nftables": [{"metainfo": {}}, {"table": {"family": "ip", "name": "t", "handle": 9}}]}
    res = EgressReservation("n", "l", "t", owned=["table"], table_handle=3)
    assert res.release(_runner(lambda a: (0, json.dumps(nft)), log)) is True
    assert not any("delete" in a for a in log)


def test_invalid_table_handle_blocks_release():
    for handle in (0, True, "7"):
        nft = {"nftables": [{"table": {"family": "ip", "name": "t", "handle": handle}}]}
        res = EgressReservation("n", "l", "t", owned=["table"])
        assert res.release(_runner(lambda a, n=nft: (0, json.dumps(n)), [])) is False
