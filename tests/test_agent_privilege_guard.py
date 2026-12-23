"""Unit tests for `dreamference.runner.agent_privilege_guard`: the no-new-privileges flag (row A68)."""

from dreamference.runner import AgentPrivilegeGuard
from dreamference.runner.agent_privilege_guard import DOCKER_OPTION, REFUSAL


def test_docker_option_pairs_the_security_opt_flag():
    assert DOCKER_OPTION == ("--security-opt", "no-new-privileges")
    assert isinstance(DOCKER_OPTION, tuple)
    assert len(DOCKER_OPTION) == 2


def test_refusal_is_the_sudo_no_new_privileges_text():
    assert isinstance(REFUSAL, str)
    assert "no new privileges" in REFUSAL
    assert "sudo" in REFUSAL
    assert "root" in REFUSAL
    assert REFUSAL == (
        'sudo: The "no new privileges" flag is set, which prevents sudo from running as root.'
    )


def test_docker_args_returns_a_fresh_list_matching_the_constant():
    first = AgentPrivilegeGuard.docker_args()
    second = AgentPrivilegeGuard.docker_args()
    assert first == list(DOCKER_OPTION)
    assert first == second
    assert isinstance(first, list)
    assert first is not second


def test_docker_args_mutation_does_not_affect_the_constant():
    args = AgentPrivilegeGuard.docker_args()
    args.append("--cap-drop=all")
    args[1] = "example.invalid"
    assert DOCKER_OPTION == ("--security-opt", "no-new-privileges")
    assert AgentPrivilegeGuard.docker_args() == ["--security-opt", "no-new-privileges"]


def test_docker_args_splat_matches_the_swe_bench_run_argv_contract():
    # `swe_bench_instance_run` builds `["run", ..., *AgentPrivilegeGuard.docker_args(), ...]`.
    argv = ["run", "-d", *AgentPrivilegeGuard.docker_args(), "--name", "node-a"]
    assert argv[argv.index("--security-opt") + 1] == "no-new-privileges"
    assert "--security-opt" in argv
    assert "no-new-privileges" in argv


def test_docker_args_join_form_is_the_docker_security_opt_value():
    assert f"{DOCKER_OPTION[0]}={DOCKER_OPTION[1]}" == "--security-opt=no-new-privileges"
