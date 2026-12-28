"""The seams one advisor command runs against."""

from collections.abc import Callable
from dataclasses import dataclass
from pathlib import Path
from typing import Final

from dreamference.advisor.engine import AdvisorEngine
from dreamference.advisor.link_keys import LinkKeys
from dreamference.advisor.link_probe import LinkProbe
from dreamference.advisor.model_source import ModelSource
from dreamference.advisor.stage_layout import PAIR, StageLayout
from dreamference.advisor.system import HostSystem
from dreamference.advisor.windows_service_manager import WindowsServiceManager

# What `advisor_drafts` and `advisor_8bit_weights` are while the settings file does not name them.
DRAFTS_ON: Final[bool] = True  # writes 16.7 tokens a second against 9.3, and the same answers
EIGHT_BIT_ON: Final[bool] = True  # writes 22.5 tokens/s against 17.6, reads 1.8 times slower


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
    # `[features] advisor_drafts` and `advisor_8bit_weights`; None: the settings file does not name it.
    drafts: bool | None = False
    eight_bit: bool | None = False
    mac: bool = False  # neither exists there, whichever layout a setup has

    @property
    def draft(self) -> int:
        """The tokens a step that a setup made now drafts: the one place that decides it."""
        return self.layout.drafts if self._on(self.drafts, DRAFTS_ON) else 0

    @property
    def weights(self) -> str:
        """The form in which a setup made now holds the weights: the one place that decides it."""
        return self.layout.weights if self._on(self.eight_bit, EIGHT_BIT_ON) else ""

    def _on(self, switch: bool | None, default: bool) -> bool:
        return (default if switch is None else switch) and not (self.windows or self.mac)
