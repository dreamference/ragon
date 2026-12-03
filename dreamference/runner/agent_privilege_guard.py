"""No agent reaches `sudo`: the no-new-privileges flag on every agent launch (spec RQ-9.2, row A68).

A process with `PR_SET_NO_NEW_PRIVS` set cannot gain privilege through a setuid binary, so `sudo` (and
the admin helper behind it) refuses it. Every Work-mode tool, agent sandbox, Night Shift and SWE-bench
agent launch is covered twice: the `ragon` launcher sets the flag on itself before it starts anything
(`ragon-rs/src/no_new_privs.rs`; the tools, Full Access ones included, inherit it, and a failure
refuses the launch), and the container launch built here adds the option of its own.
"""

from __future__ import annotations

from typing import Final

DOCKER_OPTION: Final[tuple[str, ...]] = ("--security-opt", "no-new-privileges")
REFUSAL: Final[str] = (
    'sudo: The "no new privileges" flag is set, which prevents sudo from running as root.'
)


class AgentPrivilegeGuard:
    """Builds the launch argv fragments that set no-new-privileges."""

    @classmethod
    def docker_args(cls) -> list[str]:
        """Returns the `docker run` options that set the flag in the container."""
        return list(DOCKER_OPTION)
