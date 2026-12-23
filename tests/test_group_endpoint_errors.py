"""The shaped errors of the group endpoint (specification section 2.5)."""

from dreamference.node.group_endpoint.errors import GroupEndpointError


def _err(e):
    return e.body["error"]


def test_group_endpoint_errors_overloaded_names_wait_and_lets_the_client_repeat_at_once():
    e = GroupEndpointError.overloaded(60.2)
    assert e.status == 503
    assert _err(e)["type"] == "server_error"
    assert _err(e)["code"] == "server_overloaded"
    assert "60 s" in _err(e)["message"]
    assert e.headers == {"Retry-After": "0"}
    assert set(_err(e)) == {"message", "type", "param", "code"}


def test_group_endpoint_errors_user_sessions_names_the_cap_and_the_wait():
    e = GroupEndpointError.user_sessions(4, 119.6)
    assert (e.status, e.headers) == (503, {"Retry-After": "0"})
    assert _err(e)["code"] == "user_sessions_busy"
    assert "4 sessions running" in _err(e)["message"] and "120 s" in _err(e)["message"]
    assert "1 session running" in _err(GroupEndpointError.user_sessions(1, 1))["message"]


def test_group_endpoint_errors_model_not_found_has_no_header():
    e = GroupEndpointError.model_not_found("foo")
    assert e.status == 404
    assert _err(e)["code"] == "model_not_found"
    assert "foo" in _err(e)["message"]
    assert e.headers == {}


def test_group_endpoint_errors_context_length_names_largest_context():
    e = GroupEndpointError.context_length_exceeded(65536)
    assert e.status == 400
    assert _err(e)["code"] == "context_length_exceeded"
    assert "65536" in _err(e)["message"]
    assert e.headers == {}


def test_group_endpoint_errors_all_held_keeps_message_and_retry_after_zero():
    e = GroupEndpointError.all_held("benchmark running")
    assert e.status == 503
    assert _err(e)["message"] == "benchmark running"
    assert e.headers == {"Retry-After": "0"}


def test_group_endpoint_errors_unreachable_is_502():
    e = GroupEndpointError.unreachable()
    assert e.status == 502
    assert e.headers == {}
