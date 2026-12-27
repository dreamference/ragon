"""The advisor's local state file: what setup did, so that remove and text-only undo exactly that."""

import json
import os
import re
from dataclasses import asdict, dataclass, field
from pathlib import Path
from typing import Any

from dreamference.advisor.stage_layout import EIGHT_BIT, MAC_CHAIN, StageLayout

TARGET_RE = re.compile(r"[A-Za-z0-9][A-Za-z0-9_.@:\\-]{0,120}\.target")
STATE_NAME = "state.json"
MOST_DRAFTS = 64  # the engine's own limit
MACHINE_FIELDS = {"name", "node", "key"}
PEER_RE = re.compile(r"[A-Za-z0-9][A-Za-z0-9_.:@-]{0,127}")


def valid_target(value: object) -> bool:
    """True for a systemd target unit name: no leading dash (so never an option), `.target` suffix."""
    return isinstance(value, str) and TARGET_RE.fullmatch(value) is not None


@dataclass
class AdvisorState:
    """What is recorded on this box. `previous_target` is set only when setup changed it.

    `url` and `ca_file` are the engine's address and pinned CA; the launcher exports them as
    RAGON_ADVISOR_URL and RAGON_ADVISOR_CA only while `installed` is true.

    `files` (name to bytes), `build`, `manifest` and `split` are what setup verified: the model files,
    the engine program's SHA-256, the pinned manifest's digest and the layers of each stage.

    `half` is the stage that runs here. `machines` is empty for a pair, whose other machine is `peer`.
    With more stages it names every machine in their order, each with its node id and its pairing key
    (both empty for this one), and `peer` is the machine that this stage dials, for the last stage
    the one before it.

    `services_off` names what `AdvisorServeOnly` stopped here and has to start again, and `stopping`
    those of them whose stop has not been confirmed.

    `draft` is how many tokens a step the stage drafts, and `weights` the form it holds its weights in
    ("" for 16-bit, as in a record from before there was another). Every start of it reads both here.

    `program` is the stage program that a Windows setup registers with the service manager, and
    `setup_id` the id it registers it under: the proof that the service is this setup's.
    """

    installed: bool = False
    half: int | None = None
    peer: str = ""
    link: str = ""
    previous_target: str | None = None
    peer_node: str = ""
    url: str = ""
    ca_file: str = ""
    files: dict[str, int] = field(default_factory=dict)
    build: str = ""
    manifest: str = ""
    split: str = ""
    draft: int = 0
    weights: str = ""
    program: str = ""
    setup_id: str = ""
    services_off: list[str] = field(default_factory=list)
    stopping: list[str] = field(default_factory=list)
    machines: list[dict[str, str]] = field(default_factory=list)

    def begin_setup(
        self,
        half: int,
        peer: str,
        peer_node: str,
        link: str,
        machines: list[dict[str, str]] | None = None,
    ) -> None:
        """Records whom a new setup is made with."""
        self.half, self.peer, self.peer_node, self.link = half, peer, peer_node, link
        self.machines = machines or []

    def layout(self) -> StageLayout:
        """What the recorded setup runs; the pair's when none is recorded."""
        return StageLayout.of(len(self.machines))

    def others(self) -> dict[int, str]:
        """The other machines of the setup by stage: the node id, or the name where none was kept."""
        if self.half is None:
            return {}
        if not self.machines:
            peer = self.peer_node or self.peer
            return {1 - self.half: peer} if peer else {}
        named = {stage: each["node"] or each["name"] for stage, each in enumerate(self.machines)}
        return {stage: name for stage, name in named.items() if stage != self.half}

    def nodes(self) -> set[str]:
        """The node ids of the other machines, as the setup recorded them."""
        return {self.peer_node, *(each["node"] for each in self.machines)} - {""}

    def forget_setup(self) -> None:
        """Clears what a setup recorded about the half that ran here."""
        self.installed, self.half, self.program, self.setup_id = False, None, "", ""
        self.url = self.ca_file = ""
        self.files, self.build, self.manifest, self.split = {}, "", "", ""
        self.draft, self.weights = 0, ""
        self.machines = []

    @staticmethod
    def _path(root: Path) -> Path:
        return root / STATE_NAME

    @classmethod
    def read(cls, root: Path) -> "AdvisorState":
        """Reads the file; a missing or damaged one gives the empty state."""
        return cls._recorded(root) or cls()

    @classmethod
    def damaged(cls, root: Path) -> bool:
        """Whether there is a record that cannot be read, so that nobody can tell what it says."""
        return cls._path(root).exists() and cls._recorded(root) is None

    @classmethod
    def _recorded(cls, root: Path) -> "AdvisorState | None":
        """What the file says; None when it is missing or damaged."""
        try:
            data: dict[str, Any] = json.loads(cls._path(root).read_text(encoding="utf-8"))
        except (OSError, ValueError):
            return None
        if not isinstance(data, dict):
            return None
        known = {k: v for k, v in data.items() if k in cls.__dataclass_fields__}
        if not cls._typed(known):
            return None
        # The file is user-writable; a value that reaches a privileged command is checked here.
        if known.get("previous_target") is not None and not valid_target(known["previous_target"]):
            known["previous_target"] = None
        peer = known.get("peer", "")
        if peer != "" and not (isinstance(peer, str) and PEER_RE.fullmatch(peer)):
            known["peer"] = ""
        try:
            return cls(**known)
        except TypeError:
            return None

    @staticmethod
    def _typed(known: dict[str, Any]) -> bool:
        """Whether every recorded field has the type the state declares (a bool is no half).

        A setup with a peer has a half; a record that says it is installed and names none has lost
        some of itself. A single machine with the whole model has neither.
        """
        half = known.get("half")
        files = known.get("files", {})
        target, machines = known.get("previous_target"), known.get("machines", [])
        return (
            isinstance(known.get("installed", False), bool)
            and (half is None or (isinstance(half, int) and not isinstance(half, bool)))
            and not (
                known.get("installed", False)
                and half is None
                and any(known.get(name) for name in ("peer", "peer_node", "machines"))
            )
            and isinstance(known.get("peer", ""), str)
            and isinstance(known.get("link", ""), str)
            and isinstance(known.get("peer_node", ""), str)
            and isinstance(known.get("url", ""), str)
            and isinstance(known.get("ca_file", ""), str)
            and all(
                isinstance(known.get(name, ""), str)
                for name in ("build", "manifest", "split", "program", "setup_id")
            )
            and isinstance(files, dict)
            and all(type(size) is int for size in files.values())
            and all(
                isinstance(names, list) and all(isinstance(name, str) for name in names)
                for names in (known.get("services_off", []), known.get("stopping", []))
            )
            and (target is None or isinstance(target, str))
            and type(known.get("draft", 0)) is int
            and 0 <= known.get("draft", 0) <= MOST_DRAFTS
            and known.get("weights", "") in ("", EIGHT_BIT)  # it goes into a command
            and isinstance(machines, list)
            and len(machines) in (0, MAC_CHAIN.stages)
            and all(isinstance(each, dict) and each.keys() == MACHINE_FIELDS for each in machines)
            and all(isinstance(text, str) for each in machines for text in each.values())
        )

    def write(self, root: Path) -> None:
        """Writes the file atomically; 16-bit weights are not named, as in one from before there was a choice."""
        root.mkdir(parents=True, exist_ok=True, mode=0o700)
        tmp = root / f".state.{os.getpid()}.tmp"
        tmp.unlink(missing_ok=True)
        fd = os.open(
            tmp, os.O_WRONLY | os.O_CREAT | os.O_EXCL | getattr(os, "O_NOFOLLOW", 0), 0o600
        )
        with os.fdopen(fd, "w", encoding="utf-8") as handle:
            fields = asdict(self)
            if not self.weights:
                del fields["weights"]
            handle.write(json.dumps(fields))
        tmp.replace(self._path(root))
