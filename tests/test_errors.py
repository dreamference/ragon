"""Edge cases for the shaped errors of the group endpoint (specification section 2.5)."""

from dataclasses import FrozenInstanceError

import pytest

from dreamference.node.group_endpoint.errors import (
    TYPE_INVALID,
    TYPE_NOT_FOUND,
    TYPE_SERVER,
    GroupEndpointError,
)


def _err(e):
    return e.body["error"]


def test_group_endpoint_error_is_frozen_and_defaults_headers_empty():
    e = GroupEndpointError(
        200, {"error": {"message": "m", "type": "t", "param": None, "code": "c"}}
    )
    assert e.headers == {}
    with pytest.raises(FrozenInstanceError):
        e.status = 500


def test_error_keys_and_constants_match_the_api_shape():
    assert TYPE_SERVER == "server_error"
    assert TYPE_INVALID == "invalid_request_error"
    assert TYPE_NOT_FOUND == "not_found_error"
    for e in (
        GroupEndpointError.overloaded(1),
        GroupEndpointError.model_not_found("m-1"),
        GroupEndpointError.context_length_exceeded(4096),
        GroupEndpointError.all_held("held"),
        GroupEndpointError.unreachable(),
    ):
        assert set(e.body) == {"error"}
        assert set(_err(e)) == {"message", "type", "param", "code"}


def test_overloaded_rounds_and_clamps_negative_wait():
    e = GroupEndpointError.overloaded(-5)
    assert e.status == 503
    assert _err(e)["type"] == TYPE_SERVER
    assert _err(e)["code"] == "server_overloaded"
    assert "0 s" in _err(e)["message"]
    assert e.headers == {"Retry-After": "1"}
    assert _err(e)["param"] is None
    assert GroupEndpointError.overloaded(0.4).headers == {"Retry-After": "1"}


def test_model_not_found_names_model_as_param():
    e = GroupEndpointError.model_not_found("m-1")
    assert e.status == 404
    assert _err(e)["type"] == TYPE_NOT_FOUND
    assert _err(e)["code"] == "model_not_found"
    assert _err(e)["param"] == "model"
    assert "m-1" in _err(e)["message"]
    assert e.headers == {}


def test_context_length_names_largest_context_as_messages_param():
    e = GroupEndpointError.context_length_exceeded(4096)
    assert e.status == 400
    assert _err(e)["type"] == TYPE_INVALID
    assert _err(e)["code"] == "context_length_exceeded"
    assert _err(e)["param"] == "messages"
    assert "4096 tokens" in _err(e)["message"]
    assert e.headers == {}


def test_all_held_keeps_message_and_retry_after_zero():
    e = GroupEndpointError.all_held("benchmark running")
    assert e.status == 503
    assert _err(e)["type"] == TYPE_SERVER
    assert _err(e)["code"] == "server_held"
    assert _err(e)["message"] == "benchmark running"
    assert _err(e)["param"] is None
    assert e.headers == {"Retry-After": "0"}


def test_unreachable_is_502_without_headers():
    e = GroupEndpointError.unreachable()
    assert e.status == 502
    assert _err(e)["type"] == TYPE_SERVER
    assert _err(e)["code"] == "node_unreachable"
    assert _err(e)["message"] == "The node chosen for this request could not be reached."
    assert e.headers == {}
