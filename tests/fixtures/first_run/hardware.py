"""Hardware substitutes loaded by the disposable ragon-admin processes."""

import os
from pathlib import Path
from unittest.mock import patch

from dreamference.cli import dreamference_cli_controller as cli
from dreamference.hardware import ModelDownloader
from dreamference.node.node_service_file import NodeServiceFile
from dreamference.vllm_server import HostSafetySetup, VLLMServerManager


class RunningContainer:
    """The model server's log follower stays live while the engine is serving."""

    @staticmethod
    def poll() -> None:
        return None


def install() -> None:
    """Substitute the host, model storage, and container boundaries in this process."""
    home = Path.home()
    port = int(os.environ["FIRST_RUN_FIXTURE_PORT"])
    scenario = os.environ["FIRST_RUN_FIXTURE_SCENARIO"]

    def check_host() -> bool:
        (home / "host-checked").touch()
        return scenario != "host-check"

    def download(model: str, **_kwargs: object) -> bool:
        if not (home / "host-checked").is_file():
            raise RuntimeError("model download preceded the host check")
        if scenario == "download":
            raise PermissionError("fixture model cache is unwritable")
        with (home / "downloaded").open("a", encoding="utf-8") as downloaded:
            downloaded.write(f"{model}\n")
        return True

    def start(manager: VLLMServerManager, *, model: str, **_kwargs: object) -> None:
        if model not in (home / "downloaded").read_text(encoding="utf-8").splitlines():
            raise RuntimeError("the server was started without the model")
        if scenario == "server-start":
            raise PermissionError("fixture engine cannot start")
        (home / "serving").write_text(model, encoding="utf-8")
        manager.process = RunningContainer()  # type: ignore[assignment]

    # The fixture has its own port. The production parser otherwise uses a fixed default.
    patch.object(cli, "DEFAULT_MODEL_PORT", port).start()
    patch.object(NodeServiceFile, "service_path", home / "ragon-node.service").start()
    patch.object(HostSafetySetup, "check", side_effect=check_host).start()
    patch.object(ModelDownloader, "download_model", side_effect=download).start()
    patch.object(VLLMServerManager, "start_server", new=start).start()
    # These auxiliary services are outside the first-answer path and can start host units.
    patch.object(cli.DreamferenceCLIController, "_ensure_node_sidecars", return_value=None).start()
    patch.object(
        cli.DreamferenceCLIController, "_start_diffusion_sidecar", return_value=None
    ).start()
