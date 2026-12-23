"""Unit tests for `dreamference.node.node_api_fallback`."""

from unittest.mock import MagicMock

import pytest

import dreamference.node.node_api_fallback as fallback_module
from dreamference.audit.admin_audit import CLIENTS, RISKS, AdminAudit
from dreamference.node.node_api_fallback import NodeApiFallback


@pytest.fixture
def audit_mock(monkeypatch: pytest.MonkeyPatch) -> MagicMock:
    """Replaces AdminAudit I/O while keeping the real AdminAudit.Event dataclass."""
    mock_cls = MagicMock()
    mock_cls.Event = AdminAudit.Event
    monkeypatch.setattr(fallback_module, "AdminAudit", mock_cls)
    return mock_cls


def test_constants_match_admin_audit_vocabulary() -> None:
    assert NodeApiFallback.CALLER == "cli"
    assert NodeApiFallback.CALLER in CLIENTS
    assert set(NodeApiFallback.ACTIONS) == {"status", "start", "stop", "set-model"}
    for action, risk in NodeApiFallback.ACTIONS.values():
        assert action
        assert risk in RISKS


@pytest.mark.parametrize(
    ("word", "expected_action", "expected_risk"),
    [
        ("status", "status", "read"),
        ("start", "server.start", "risky"),
        ("stop", "server.stop", "risky"),
    ],
)
def test_record_maps_commands_without_argument(
    audit_mock: MagicMock, word: str, expected_action: str, expected_risk: str
) -> None:
    reason = "https://node-a.example.invalid unreachable"
    NodeApiFallback.record("node-a", word, reason, 0)

    audit_mock.assert_called_once_with()
    audit_mock.return_value.record.assert_called_once_with(
        AdminAudit.Event(
            user="cli",
            user_id="cli",
            client="cli",
            origin="node",
            node="node-a",
            action=expected_action,
            risk=expected_risk,
            result="ok",
            inputs={"transport": "ssh", "fallback": reason},
        )
    )


@pytest.mark.parametrize(
    ("request_text", "expected_model"),
    [
        ("set-model model-a", "model-a"),
        ("set-model org/model-a --rev main", "org/model-a --rev main"),
    ],
)
def test_record_includes_model_name_argument(
    audit_mock: MagicMock, request_text: str, expected_model: str
) -> None:
    NodeApiFallback.record("node-a", request_text, "api timeout", 0)

    event = audit_mock.return_value.record.call_args.args[0]
    assert event.action == "main-model.set"
    assert event.risk == "change"
    assert event.result == "ok"
    assert event.inputs == {
        "modelName": expected_model,
        "transport": "ssh",
        "fallback": "api timeout",
    }


def test_record_omits_model_name_when_trailing_space_leaves_empty_argument(
    audit_mock: MagicMock,
) -> None:
    NodeApiFallback.record("node-a", "set-model ", "connection refused", 0)

    event = audit_mock.return_value.record.call_args.args[0]
    assert event.inputs == {"transport": "ssh", "fallback": "connection refused"}


@pytest.mark.parametrize("code", [1, 255, -1])
def test_record_marks_nonzero_exit_code_as_failed(audit_mock: MagicMock, code: int) -> None:
    NodeApiFallback.record("node-a", "start", "tls handshake failed", code)

    event = audit_mock.return_value.record.call_args.args[0]
    assert event.result == "failed"


@pytest.mark.parametrize("request_text", ["", "restart", "logs --tail 20", "STATUS", " status"])
def test_record_ignores_words_outside_actions(audit_mock: MagicMock, request_text: str) -> None:
    NodeApiFallback.record("node-a", request_text, "no route to example.invalid", 0)

    audit_mock.assert_not_called()


@pytest.mark.parametrize(
    "exc",
    [OSError("disk full"), PermissionError("read-only"), ImportError("No module named 'fcntl'")],
)
def test_record_suppresses_os_and_import_errors(audit_mock: MagicMock, exc: Exception) -> None:
    audit_mock.return_value.record.side_effect = exc
    assert NodeApiFallback.record("node-a", "status", "api down", 0) is None

    audit_mock.side_effect = exc
    assert NodeApiFallback.record("node-a", "stop", "api down", 1) is None
