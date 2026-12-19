"""The control routes read a Content-Length of plain ASCII digits, and refuse anything else."""

import asyncio

import pytest

from dreamference.vllm_server.model_gate_control import ModelGateControl


def _control():
    async def fetch(path, bearer):
        return 200, {}

    async def respond(*args, **kwargs):
        return None

    return ModelGateControl(("127.0.0.1", 1), fetch, respond, lambda line: None)


def _body(length: bytes, data: bytes = b"{}"):
    async def run():
        reader = asyncio.StreamReader()
        reader.feed_data(data)
        reader.feed_eof()
        return await _control().read_body(reader, [(b"Content-Length", length)])

    return asyncio.run(run())


def test_a_plain_digit_length_reads_that_many_bytes():
    assert _body(b"2") == b"{}"


@pytest.mark.parametrize(
    "length",
    ["\u00b2".encode("latin-1"), b"+2", b"2_0", b"-2", b"2.0", b"0x2", b"9" * 5000],
    ids=range(7),
)
def test_any_other_length_is_refused_not_raised(length):
    assert _body(length) is None
