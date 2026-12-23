"""Every `add_argument` in the 0.9.11 admin and service parsers carries non-empty help text."""

import ast
from pathlib import Path

import pytest

REPO_ROOT = Path(__file__).resolve().parents[1]
FILES = [
    "dreamference/accounts/accounts_admin.py",
    "dreamference/accounts/accounts_enterprise_admin.py",
    "dreamference/accounts/accounts_enterprise_assignment_admin.py",
    "dreamference/accounts/accounts_enterprise_link_admin.py",
    "dreamference/accounts/accounts_enterprise_mode_admin.py",
    "dreamference/accounts/accounts_enterprise_recheck_admin.py",
    "dreamference/accounts/accounts_migrate.py",
    "dreamference/accounts/accounts_service.py",
    "dreamference/cli/dreamference_cli_controller.py",
    "dreamference/cli/emergency_cmds.py",
    "dreamference/node/node_job_sender.py",
    "dreamference/vllm_server/model_gate_service.py",
]


@pytest.mark.parametrize("relative", FILES)
def test_every_flag_has_help(relative: str) -> None:
    """No `add_argument` call in the file lacks a help string."""
    tree = ast.parse((REPO_ROOT / relative).read_text(encoding="utf-8"))
    missing = []
    for node in ast.walk(tree):
        if isinstance(node, ast.Call) and getattr(node.func, "attr", "") == "add_argument":
            help_arg = {k.arg: k.value for k in node.keywords}.get("help")
            if help_arg is None or (
                isinstance(help_arg, ast.Constant) and not str(help_arg.value).strip()
            ):
                missing.append(node.lineno)
    assert not missing, f"{relative}: add_argument without help at lines {missing}"
