"""Store and verify a local pair of benchmark snapshots for one measured arm."""

import asyncio
import hashlib
import ipaddress
import json
import os
import subprocess
import tempfile
from collections.abc import Callable
from functools import partial
from pathlib import Path
from typing import Any, Final
from urllib.parse import urlsplit

from dreamference.vllm_server.container_record import FULL_CONTAINER_ID, ContainerRecord
from dreamference.vllm_server.model_gate_adapters import ModelGateAdapters
from dreamference.vllm_server.model_gate_metrics import (
    COUNTERS_PATH,
    FALLBACK_REASONS,
    GAUGES,
    PENALTY_NAME,
    REQUEST_TOTALS,
    SNAPSHOT_LIMIT,
    SNAPSHOT_TIMEOUT,
    SPEC_NAMES,
    ModelGateMetrics,
)

PHASES: Final = ("start", "end")
CHECK: Final = "check"
SERVICE: Final = "service"
ENGINE: Final = "engine"
SOURCES: Final = (SERVICE, ENGINE)
HTTP: Final = "http"
HTTP_OK: Final = 200
DOCKER_RUNNING: Final = "true"
LOCALHOST: Final = "localhost"
GENERATION_LIMIT: Final = 128
SCHEMA: Final = 1
BYTE_TOTALS: Final = ("model_sync_verified_bytes_total", "stage_link_received_bytes_total")
ENGINE_GAUGES: Final = ("kv_pool_tokens", "running_requests", "queued_requests")


class BenchmarkSnapshots:
    """One pair per source in a private local directory beside an arm's result."""

    def __init__(  # noqa: PLR0913 - the kit pins the arm, sources and recipe together
        self,
        directory: Path,
        run: str,
        arm: str,
        build: str,
        service: str,
        engine: str,
        family: str,
        *,
        speculative: bool = False,
        penalty: bool = False,
        receiving: tuple[str, ...] = (),
        engine_generation: Callable[[], str | None] | None = None,
    ) -> None:
        """Bind the output directory to this arm's sources and pinned recipe.

        Args:
            directory: Private local artifact directory, dedicated to one arm.
            run: The kit's run identifier.
            arm: The kit's arm identifier.
            build: The build pinned by the kit for this arm.
            service: Base URL of this node's gate on loopback.
            engine: Base URL of the raw engine on loopback.
            family: Metrics family advertised by the pinned engine.
            speculative: Require speculative token totals.
            penalty: Require penalty fallback totals for all supported reasons.
            receiving: Additional service byte counters required by the recipe.
            engine_generation: Optional local supervisor probe for engines without a startup
                metric. It must identify the running process, not just its build or node name.
        """
        if family not in GAUGES or not set(receiving) <= set(BYTE_TOTALS):
            raise ValueError("Unknown benchmark recipe")
        if not (run and arm and build):
            raise ValueError("Benchmark snapshots need a run, arm and build")
        self.directory = directory
        self.identity = {
            "schema": SCHEMA,
            "run": run,
            "arm": arm,
            "build": build,
            "engine_family": family,
        }
        self.targets = {"service": service, "engine": engine}
        self.family = family
        self.speculative = speculative
        self.penalty = penalty
        self.engine_generation = engine_generation
        self.required = {
            "service": (*REQUEST_TOTALS, *receiving),
            "engine": (
                *ENGINE_GAUGES,
                "prompt_tokens_total",
                "generation_tokens_total",
                *(("drafted_tokens_total", "accepted_tokens_total") if speculative else ()),
                *(
                    tuple(f"penalty_fallback_{r}_total" for r in FALLBACK_REASONS)
                    if penalty
                    else ()
                ),
            ),
        }

    @staticmethod
    async def _read(url: str, path: str) -> bytes:
        destination = urlsplit(url)
        host = destination.hostname
        if host == LOCALHOST:
            host = "127.0.0.1"
        try:
            address = ipaddress.ip_address(host or "")
        except ValueError:
            raise ValueError("Benchmark source must be a loopback address") from None
        if (
            not address.is_loopback
            or destination.scheme != HTTP
            or destination.username is not None
            or destination.password is not None
            or destination.path not in ("", "/")
            or destination.query
            or destination.fragment
        ):
            raise ValueError("Benchmark source must be a loopback HTTP address")
        port = destination.port or 80
        authority = f"[{address}]" if isinstance(address, ipaddress.IPv6Address) else str(address)
        request = f"GET {path} HTTP/1.1\r\nHost: {authority}:{port}\r\nConnection: close\r\n\r\n"
        status, body = await ModelGateAdapters.exchange(
            (str(address), port),
            request.encode("ascii"),
            limit=SNAPSHOT_LIMIT,
            timeout=SNAPSHOT_TIMEOUT,
        )
        if status != HTTP_OK:
            raise ValueError("Benchmark source did not return a bounded snapshot")
        return body

    def _engine(self, body: bytes) -> dict[str, object]:
        metrics = ModelGateMetrics(body)
        values: dict[str, object] = {
            **metrics.gauges(self.family),
            "process_generation": metrics.generation(),
            "prompt_tokens_total": metrics.total(f"{self.family}:prompt_tokens_total"),
            "generation_tokens_total": metrics.total(f"{self.family}:generation_tokens_total"),
        }
        if self.speculative:
            # Ragon's engine uses the SGLang gauge names, with Ragon's speculative counters.
            spec = SPEC_NAMES[self.family]
            values["drafted_tokens_total"], values["accepted_tokens_total"] = (
                metrics.total(name) for name in spec
            )
        if self.penalty:
            values.update(
                {
                    f"penalty_fallback_{reason}_total": metrics.total(PENALTY_NAME, reason)
                    for reason in FALLBACK_REASONS
                }
            )
        return values

    def _sample(self, record: object, source: str) -> tuple[str, dict[str, int]]:
        if not isinstance(record, dict):
            raise ValueError(f"{source} snapshot is not an object")
        generation = record.get("process_generation")
        if not isinstance(generation, str) or not generation or len(generation) > GENERATION_LIMIT:
            raise ValueError(f"{source} snapshot has no valid process generation")
        values = {}
        for field in self.required[source]:
            value = record.get(field)
            if type(value) is not int or not 0 <= value < 2**64:
                raise ValueError(f"{source} snapshot lacks a valid {field}")
            values[field] = value
        return generation, values

    @staticmethod
    def _load(path: Path) -> bytes:
        try:
            with path.open("rb") as stream:
                data = stream.read(SNAPSHOT_LIMIT + 1)
        except OSError:
            raise ValueError(f"Missing or unreadable benchmark artifact {path.name}") from None
        if len(data) > SNAPSHOT_LIMIT:
            raise ValueError(f"Oversized benchmark artifact {path.name}")
        return data

    @staticmethod
    def _write(path: Path, data: bytes, *, replace: bool = False) -> None:
        with tempfile.NamedTemporaryFile(dir=path.parent, delete=False) as stream:
            temporary = Path(stream.name)
            try:
                stream.write(data)
                stream.close()
                if replace:
                    temporary.replace(path)
                else:
                    os.link(temporary, path)
            except OSError:
                raise ValueError(f"Could not store benchmark artifact {path.name}") from None
            finally:
                temporary.unlink(missing_ok=True)

    def _manifest(self) -> dict[str, Any]:
        record = json.loads(self._load(self.directory / "manifest.json"))
        if (
            not isinstance(record, dict)
            or any(record.get(key) != value for key, value in self.identity.items())
            or not isinstance(record.get("samples"), dict)
        ):
            raise ValueError("Benchmark manifest does not match the arm and build")
        return record

    def capture(self, phase: str) -> dict[str, dict[str, int]]:
        """Take one snapshot per source before or after the timed workload."""
        if phase not in PHASES:
            raise ValueError("Unknown benchmark phase")
        self.directory.mkdir(mode=0o700, parents=True, exist_ok=True)
        manifest_path = self.directory / "manifest.json"
        manifest: dict[str, Any] = (
            self._manifest() if manifest_path.exists() else {**self.identity, "samples": {}}
        )
        values = {}
        for source in SOURCES:
            name = f"{phase}-{source}.json"
            if name in manifest["samples"] or (self.directory / name).exists():
                raise ValueError("Benchmark phase already captured, use a fresh arm directory")
            try:
                record = self._read_source(source)
                generation, values[source] = self._sample(record, source)
            except (ValueError, RecursionError, OSError) as error:
                raise ValueError(f"Invalid {phase} {source} benchmark snapshot") from error
            metadata = {
                **self.identity,
                "source": source,
                "phase": phase,
                "process_generation": generation,
            }
            sample = json.dumps({**metadata, "counters": values[source]}, sort_keys=True).encode()
            self._write(self.directory / name, sample)
            manifest["samples"][name] = {**metadata, "sha256": hashlib.sha256(sample).hexdigest()}
            self._write(manifest_path, json.dumps(manifest, sort_keys=True).encode(), replace=True)
        return values

    def _read_source(self, source: str) -> object:
        if source == SERVICE:
            return json.loads(asyncio.run(self._read(self.targets[source], COUNTERS_PATH)))
        probe = self.engine_generation
        before = probe() if probe is not None else None
        values = self._engine(asyncio.run(self._read(self.targets[source], "/metrics")))
        if probe is not None:
            if not before or before != probe():
                raise ValueError("Engine process changed or was unavailable during the snapshot")
            observed = values.get("process_generation")
            values["process_generation"] = hashlib.sha256(
                f"{before}\n{observed}".encode()
            ).hexdigest()
        return values

    def validate(self) -> None:
        """Refuse the result unless all four snapshots bind and the totals are monotonic."""
        manifest = self._manifest()
        expected = {f"{phase}-{source}.json" for source in SOURCES for phase in PHASES}
        if set(manifest["samples"]) != expected:
            raise ValueError("Benchmark snapshot pair is incomplete")
        for source in SOURCES:
            pair = {}
            for phase in PHASES:
                name = f"{phase}-{source}.json"
                data = self._load(self.directory / name)
                entry = manifest["samples"][name]
                if (
                    not isinstance(entry, dict)
                    or entry.get("sha256") != hashlib.sha256(data).hexdigest()
                ):
                    raise ValueError(f"Benchmark snapshot hash mismatch for {name}")
                record = json.loads(data)
                metadata = {**self.identity, "source": source, "phase": phase}
                if not isinstance(record, dict) or any(
                    record.get(key) != value or entry.get(key) != value
                    for key, value in metadata.items()
                ):
                    raise ValueError(f"Snapshot belongs to another build, source or phase: {name}")
                counters = record.get("counters")
                if not isinstance(counters, dict) or set(counters) != set(self.required[source]):
                    raise ValueError(f"Invalid counter schema in {name}")
                pair[phase] = self._sample(
                    {**counters, "process_generation": record.get("process_generation")}, source
                )
                if entry.get("process_generation") != pair[phase][0]:
                    raise ValueError(f"Invalid process generation in {name}")
            (before, starts), (after, ends) = pair["start"], pair["end"]
            if before != after:
                raise ValueError(f"Benchmark {source} restarted between snapshots")
            if any(
                ends[name] < value for name, value in starts.items() if name not in ENGINE_GAUGES
            ):
                raise ValueError(f"Benchmark {source} counter decreased")


def _container_generation(port: int) -> str | None:
    """Identify a running managed engine, including a restart of the same container."""
    for target in ContainerRecord.targets(f"dreamference-vllm-{port}"):
        try:
            inspected = subprocess.run(
                [
                    "docker",
                    "inspect",
                    "--format",
                    "{{.State.Running}} {{.Id}} {{.State.StartedAt}}",
                    target,
                ],
                capture_output=True,
                text=True,
                timeout=SNAPSHOT_TIMEOUT,
                check=False,
            )
        except (OSError, subprocess.SubprocessError):
            return None
        running, _, identity = inspected.stdout.strip().partition(" ")
        container, _, started = identity.partition(" ")
        if (
            inspected.returncode == 0
            and running == DOCKER_RUNNING
            and FULL_CONTAINER_ID.fullmatch(container)
            and started
            and not started.startswith("0001-")
        ):
            return identity
    return None


def _managed_engine_probe(service: str, engine: str) -> Callable[[], str | None] | None:
    """Use the service's engine container when the supplied ports match the managed layout."""
    from dreamference.vllm_server.model_gate import ModelGate

    port = urlsplit(service).port or 80
    engine_port = urlsplit(engine).port or 80
    return (
        partial(_container_generation, port) if ModelGate.engine_port(port) == engine_port else None
    )


def main() -> int:
    """Let a kit capture outside its timer and check the stored artifacts before output."""
    import argparse
    import sys

    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("phase", choices=(*PHASES, CHECK))
    parser.add_argument("directory", type=Path)
    parser.add_argument("--run", required=True)
    parser.add_argument("--arm", required=True)
    parser.add_argument("--build", required=True)
    parser.add_argument("--service", default="")
    parser.add_argument("--engine", default="")
    parser.add_argument("--family", required=True, choices=GAUGES)
    parser.add_argument("--speculative", action="store_true")
    parser.add_argument("--penalty", action="store_true")
    parser.add_argument("--receiving", action="append", choices=BYTE_TOTALS, default=[])
    args = parser.parse_args()
    try:
        pair = BenchmarkSnapshots(
            args.directory,
            args.run,
            args.arm,
            args.build,
            args.service,
            args.engine,
            args.family,
            speculative=args.speculative,
            penalty=args.penalty,
            receiving=tuple(args.receiving),
            engine_generation=(
                None if args.phase == CHECK else _managed_engine_probe(args.service, args.engine)
            ),
        )
        if args.phase == CHECK:
            pair.validate()
            print(pair.directory)  # noqa: T201 - local kit output
        else:
            pair.capture(args.phase)
    except (ValueError, RecursionError, OSError) as error:
        # Capture and validation errors use controlled artifact names and never include a response.
        detail = str(error) if type(error) is ValueError else type(error).__name__
        print(f"Benchmark snapshot check failed: {detail}", file=sys.stderr)  # noqa: T201
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
