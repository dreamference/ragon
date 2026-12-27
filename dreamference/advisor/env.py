"""The seams one advisor command runs against."""

from collections.abc import Callable
from dataclasses import dataclass
from pathlib import Path

from dreamference.advisor.engine import AdvisorEngine
from dreamference.advisor.link_keys import LinkKeys
from dreamference.advisor.link_probe import LinkProbe
from dreamference.advisor.model_source import ModelSource
from dreamference.advisor.stage_layout import PAIR, StageLayout
from dreamference.advisor.system import HostSystem
from dreamference.advisor.windows_service_manager import WindowsServiceManager


@dataclass
class AdvisorEnv:
    """The advisor directory and the injected engine, model source, host, link probe and link keys."""

    root: Path
    engine: AdvisorEngine
    source: ModelSource
    system: HostSystem
    probe: LinkProbe
    keys: LinkKeys
    manifest_sha256: str | None = None  # pinned in the build; None refuses every fetch
    peer_id: Callable[[str], str] | None = None
    stage_manifest: str = ""  # what the engine compares when that is not `manifest_sha256`
    windows: bool = False
    windows_service: WindowsServiceManager | None = None
    windows_pair_enabled: bool = False
    layout: StageLayout = PAIR
    own_names: Callable[[], set[str]] = set  # what this machine may be called in `--machines`
    chain: "AdvisorEnv | None" = None  # for three stages; None while `advisor_mac_chain` is off
    out_of_preview: bool = False  # release label for the Spark pair
    drafts: bool = False  # `[features] advisor_drafts`

    @property
    def draft(self) -> int:
        """The tokens a step that a setup made now drafts: the one place that decides it."""
        return self.layout.drafts if self.drafts and not self.windows else 0
