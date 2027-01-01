"""The one place `ragon-admin swe-bench` runs `docker` (specs/DREAMFERENCE_RAGON_SWE_BENCH.md).

Every container, image and network command of the benchmark goes through `SweBenchDocker.run`
or `SweBenchDocker.popen`, so the test suite replaces two methods and nothing in it can start a
container, pull an image or reach the network.
"""

import json
import os
import subprocess
import sys
import time
from typing import IO, Any, Final

from dreamference.swe_bench import swe_bench_settings

# The variable `image_path` reads from an image's configuration.
PATH_VARIABLE: Final[str] = "PATH"


PULL_ATTEMPTS: Final[int] = 3
# Names the box holding the locally built images, for the message when one is missing.
BUILT_IMAGE_BOX_ENV: Final[str] = "SWE_BENCH_BUILT_IMAGE_BOX"
PULL_RETRY_SECONDS: Final[int] = 30
# The exit code `run` reports for a command that ran out of time, as `timeout` does.
TIMED_OUT: Final[int] = 124


class SweBenchDocker:
    """Thin wrappers over the `docker` command line."""

    @classmethod
    def run(
        cls,
        args: list[str],
        timeout: float | None = None,
        input_text: str | None = None,
        *,
        env: dict[str, str] | None = None,
    ) -> subprocess.CompletedProcess:
        """Runs `docker <args>` to completion.

        Args:
            args: The arguments after `docker`.
            timeout: Seconds to wait; None waits for ever.
            input_text: Text for the command's standard input, if any.
            env: Variables to overlay on the Docker client's environment.

        Returns:
            subprocess.CompletedProcess: With `stdout` and `stderr` as text. A timeout is
            reported as return code 124.
        """
        try:
            return subprocess.run(
                ["docker", *args],
                capture_output=True,
                text=True,
                timeout=timeout,
                input=input_text,
                env={**os.environ, **env} if env else None,
                stdin=None if input_text is not None else subprocess.DEVNULL,
            )
        except subprocess.TimeoutExpired as error:
            # Bytes even with `text=True`: Python raises before it decodes them.
            partial: str | bytes = error.output or b""
            stdout = partial if isinstance(partial, str) else partial.decode("utf-8", "replace")
            return subprocess.CompletedProcess(["docker", *args], TIMED_OUT, stdout, "timed out")
        except OSError as error:
            return subprocess.CompletedProcess(["docker", *args], 127, "", str(error))

    @classmethod
    def popen(cls, args: list[str], stdout: IO[Any]) -> subprocess.Popen:
        """Starts `docker <args>` and returns at once, for the agent's long `docker exec`.

        Args:
            args: The arguments after `docker`.
            stdout: Where its output (and errors) go.

        Returns:
            subprocess.Popen: The running client.
        """
        return subprocess.Popen(
            ["docker", *args],
            stdin=subprocess.DEVNULL,
            stdout=stdout,
            stderr=subprocess.STDOUT,
            start_new_session=True,
        )

    @classmethod
    def image_digest(cls, image: str) -> str | None:
        """Identifies a local image.

        Args:
            image: The image reference.

        Returns:
            Optional[str]: Its repository digest (or image id when it has none); None if the
            image is not present locally.
        """
        result = cls.run(
            ["image", "inspect", image, "--format", "{{json .RepoDigests}} {{.Id}}"], timeout=60
        )
        if result.returncode != 0:
            return None
        digests, _, image_id = result.stdout.strip().rpartition(" ")
        try:
            listed = json.loads(digests)
        except ValueError:
            listed = []
        return listed[0].split("@")[-1] if listed else image_id

    @classmethod
    def image_path(cls, image: str) -> str | None:
        """Reads the PATH an image configures.

        Args:
            image: The image reference.

        Returns:
            str | None: The value of its `PATH` variable; None when the image is absent or sets none.
        """
        result = cls.run(
            ["image", "inspect", image, "--format", "{{json .Config.Env}}"], timeout=60
        )
        if result.returncode != 0:
            return None
        try:
            variables = json.loads(result.stdout.strip() or "null") or []
        except ValueError:
            return None
        for variable in variables:
            name, _, value = str(variable).partition("=")
            if name == PATH_VARIABLE:
                return value
        return None

    @classmethod
    def ensure_image(cls, image: str) -> str | None:
        """Makes an image present locally, pulling it if needed.

        Args:
            image: The image reference.

        Returns:
            Optional[str]: Its digest, or None when it could not be pulled or its digest differs from the pinned one
            (`SweBenchImagePins`; an image pulled just now is removed again).
        """
        from dreamference.swe_bench.swe_bench_image_pins import SweBenchImagePins

        digest = cls.image_digest(image)
        pulled = False
        if not digest:
            for attempt in range(PULL_ATTEMPTS):
                result = cls.run(["pull", "-q", image], timeout=3600)
                if result.returncode == 0:
                    break
                sys.stdout.write(
                    f"⚠️ pulling {image} failed (attempt {attempt + 1} of {PULL_ATTEMPTS}): "
                    f"{((result.stderr or result.stdout or '').strip()[-400:]) or 'no output from docker pull'}\n"
                )
                if attempt + 1 < PULL_ATTEMPTS:
                    time.sleep(PULL_RETRY_SECONDS)
            else:
                if image.startswith(f"{swe_bench_settings.BUILT_IMAGE_REPO}:"):
                    holder = os.environ.get(BUILT_IMAGE_BOX_ENV) or "the box that built it"
                    sys.stdout.write(
                        f"❌ {image} is built locally, not pulled: it exists only on {holder} "
                        f"(pull error above); run there or build it with `swe-bench build-images`.\n"
                    )
                return None
            digest, pulled = cls.image_digest(image), True
        problem = SweBenchImagePins.problem(image, digest)
        if problem:
            sys.stdout.write(f"❌ {problem}\n")
            if pulled:
                cls.run(["rmi", image], timeout=300)
            return None
        return digest

    @classmethod
    def ensure_network(cls, name: str) -> str | None:
        """Creates the internal network if it does not exist, and finds its gateway.

        Args:
            name: The network's name.

        Returns:
            Optional[str]: The gateway address (where the model server answers from inside the
            network), or None when the network could not be made or is not internal.
        """
        described = cls.network(name)
        if described is None:
            if cls.run(["network", "create", "--internal", name], timeout=60).returncode != 0:
                return None
            described = cls.network(name)
        if not described or not described.get("Internal"):
            return None
        for config in (described.get("IPAM") or {}).get("Config") or []:
            if config.get("Gateway"):
                return str(config["Gateway"])
        return None

    @classmethod
    def subnet(cls, name: str) -> str | None:
        """The internal network's subnet.

        Every instance container's address is in it, which is how the model gate tells the run's
        requests from everyone else's.

        Args:
            name: The network's name.

        Returns:
            Optional[str]: The subnet (e.g. `172.30.0.0/16`), or None if it cannot be read.
        """
        described = cls.network(name) or {}
        for config in (described.get("IPAM") or {}).get("Config") or []:
            if config.get("Subnet"):
                return str(config["Subnet"])
        return None

    @classmethod
    def network(cls, name: str) -> dict[str, Any] | None:
        """Describes a network.

        Args:
            name: The network's name.

        Returns:
            Optional[Dict[str, Any]]: `docker network inspect`'s record, or None if absent.
        """
        result = cls.run(["network", "inspect", name], timeout=60)
        if result.returncode != 0:
            return None
        try:
            records = json.loads(result.stdout)
        except ValueError:
            return None
        return records[0] if records else None
