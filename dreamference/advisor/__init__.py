"""The Advisor product surface: setup, status, remove behind an engine seam (rows I-cmd)."""

from dreamference.advisor.engine import AdvisorEngine, StubAdvisorEngine
from dreamference.advisor.env import AdvisorEnv
from dreamference.advisor.link import LinkMeasure, LinkProbe, LinkReading
from dreamference.advisor.service import AdvisorService
from dreamference.advisor.state import AdvisorState
from dreamference.advisor.store import ManifestEntry, ModelHashError, ModelSource, ModelStore
from dreamference.advisor.system import HostSystem, SystemdHost

__all__ = [
    "AdvisorEngine",
    "AdvisorEnv",
    "AdvisorService",
    "AdvisorState",
    "HostSystem",
    "LinkMeasure",
    "LinkProbe",
    "LinkReading",
    "ManifestEntry",
    "ModelHashError",
    "ModelSource",
    "ModelStore",
    "StubAdvisorEngine",
    "SystemdHost",
]
