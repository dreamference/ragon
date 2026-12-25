"""The test files that one part of the Windows QA run's Python job leaves to the other parts.

    windows_qa_parts.py PART/PARTS > ignored.args     then     pytest tests/ @ignored.args

The whole suite needs about two hours on a hosted Windows machine, so windows-qa.yml runs it in
parts. The parts come from the files on disk and the times below: a new file needs no entry here. The
output names what a part leaves out, not what it runs, so a file this script does not know runs in
every part instead of in none.
"""

import re
import sys
from pathlib import Path
from typing import Final

TESTS: Final = Path(__file__).resolve().parents[2] / "tests"

# Seconds of every file that took 20 or more on windows-latest, each in its own pytest (run 51758292138,
# 2026-12-25). test_codex_test_runner.py was cut at 158 s, so it counts with the suite's limit per test.
SECONDS: Final[dict[str, int]] = {
    "test_accounts_bindings.py": 26,
    "test_accounts_browser_password.py": 20,
    "test_accounts_enterprise.py": 51,
    "test_accounts_enterprise_links.py": 27,
    "test_accounts_enterprise_modes.py": 34,
    "test_accounts_enterprise_recheck.py": 54,
    "test_accounts_enterprise_suspended.py": 41,
    "test_accounts_oauth.py": 57,
    "test_adapter_train_command.py": 83,
    "test_adapter_train_generate.py": 55,
    "test_adapter_train_tasks.py": 43,
    "test_admin_exec.py": 21,
    "test_admin_jobs.py": 27,
    "test_advisor_command.py": 53,
    "test_advisor_real.py": 23,
    "test_app_egress_ci.py": 27,
    "test_as_team.py": 30,
    "test_ask_conformance_run.py": 59,
    "test_ask_conformance_staging.py": 44,
    "test_browser_eval.py": 95,
    "test_claude_conformance.py": 44,
    "test_claude_conformance_node.py": 158,
    "test_cli_sidecar_real_commands.py": 28,
    "test_cli_unknown_arguments.py": 25,
    "test_codex_test_runner.py": 300,
    "test_conftest_guards.py": 40,
    "test_desk_eval.py": 62,
    "test_desk_gate_cli.py": 69,
    "test_desk_tasks.py": 113,
    "test_docs_claude_api.py": 88,
    "test_engine_chat_workflow.py": 480,
    "test_engine_ctest_workflow.py": 20,
    "test_forge.py": 21,
    "test_gate_api_services.py": 107,
    "test_group_endpoint_placement_random.py": 23,
    "test_install_node_ps1.py": 82,
    "test_known_bugs.py": 25,
    "test_model_gate.py": 41,
    "test_model_gate_auth.py": 181,
    "test_model_gate_claude.py": 64,
    "test_model_gate_claude_access.py": 41,
    "test_model_gate_claude_image_urls.py": 84,
    "test_model_gate_claude_images.py": 25,
    "test_model_gate_claude_thinking.py": 32,
    "test_model_gate_router_wiring.py": 26,
    "test_model_gate_tls.py": 21,
    "test_move_primary.py": 142,
    "test_night_shift.py": 109,
    "test_night_shift_best_of_n.py": 126,
    "test_node.py": 25,
    "test_node_first_model.py": 27,
    "test_node_pairing.py": 43,
    "test_node_remove.py": 22,
    "test_pairing_requests.py": 35,
    "test_psi_watchdog_order.py": 32,
    "test_required_ci_jobs.py": 442,
    "test_router_proof.py": 23,
    "test_seat_caps.py": 28,
    "test_swe_bench.py": 323,
    "test_vllm_server_start_env.py": 31,
}
# The mean of the other files of that run.
OTHER_SECONDS: Final = 3


def test_files(tests: Path = TESTS) -> list[str]:
    """Return every file pytest collects below `tests`, relative to it, with forward slashes."""
    found = {*tests.rglob("test_*.py"), *tests.rglob("*_test.py")}
    return sorted(path.relative_to(tests).as_posix() for path in found)


def split(files: list[str], parts: int) -> list[list[str]]:
    """Put each file, the slowest first, into the part that has the least to do so far."""
    result: list[list[str]] = [[] for _ in range(parts)]
    for file in sorted(files, key=lambda name: (-SECONDS.get(name, OTHER_SECONDS), name)):
        min(result, key=seconds).append(file)
    return result


def seconds(files: list[str]) -> int:
    """Return the time these files are expected to take on windows-latest."""
    return sum(SECONDS.get(file, OTHER_SECONDS) for file in files)


def main(argv: list[str]) -> None:
    """Write one `--ignore` argument for each file that is not in the part named on the command line."""
    match = re.fullmatch(r"([1-9]\d*)/([1-9]\d*)", argv[0]) if len(argv) == 1 else None
    if match is None or int(match[1]) > int(match[2]):
        sys.exit(f"usage: windows_qa_parts.py PART/PARTS, for example 1/6, not {argv}")
    files = test_files()
    mine = split(files, int(match[2]))[int(match[1]) - 1]
    sys.stderr.write(
        f"part {argv[0]}: {len(mine)} of {len(files)} test files, about {seconds(mine)} s\n"
    )
    sys.stdout.write("".join(f"--ignore=tests/{file}\n" for file in files if file not in mine))


if __name__ == "__main__":
    main(sys.argv[1:])
