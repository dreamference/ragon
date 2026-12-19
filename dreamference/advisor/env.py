"""The seams one advisor command runs against."""

from dataclasses import dataclass
from pathlib import Path

from dreamference.advisor.engine import AdvisorEngine
from dreamference.advisor.link import LinkProbe
from dreamference.advisor.store import ModelSource
from dreamference.advisor.system import HostSystem


@dataclass
class AdvisorEnv:
    """The advisor directory and the injected engine, model source, host and link probe."""

    root: Path
    engine: AdvisorEngine
    source: ModelSource
    system: HostSystem
    probe: LinkProbe
