"""The seams one advisor command runs against."""

from dataclasses import dataclass
from pathlib import Path

from dreamference.advisor.engine import AdvisorEngine
from dreamference.advisor.link_keys import LinkKeys
from dreamference.advisor.link_probe import LinkProbe
from dreamference.advisor.model_source import ModelSource
from dreamference.advisor.system import HostSystem


@dataclass
class AdvisorEnv:
    """The advisor directory and the injected engine, model source, host, link probe and link keys."""

    root: Path
    engine: AdvisorEngine
    source: ModelSource
    system: HostSystem
    probe: LinkProbe
    keys: LinkKeys
    trusted_manifest_digest: (
        str  # AD1 F6: the release's manifest digest, required (no unchecked mode)
    )
