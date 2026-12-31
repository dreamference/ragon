"""specs/DREAMFERENCE_RAGON_UPDATE_ROLLBACK.md against tracker #215 and the tree it describes."""

import re
from pathlib import Path

import pytest

REPO = Path(__file__).resolve().parent.parent
NAME = "DREAMFERENCE_RAGON_UPDATE_ROLLBACK.md"
SPEC = REPO / "specs" / NAME


def _section(number: int) -> str:
    """The text of the spec's section `number`, without the next heading."""
    text = SPEC.read_text(encoding="utf-8")
    return re.split(r"^## ", text, flags=re.MULTILINE)[number]


def _rows(text: str) -> dict[str, list[str]]:
    """Table rows by their first cell."""
    cells = [line.strip("|").split("|") for line in text.splitlines() if line.startswith("|")]
    return {row[0].strip(" *"): [cell.strip() for cell in row[1:]] for row in cells}


def test_the_index_and_the_watchdog_spec_link_it():
    for page in ("README.md", "DREAMFERENCE_PRIMARY_WATCHDOG.md"):
        assert NAME in (REPO / "specs" / page).read_text(encoding="utf-8"), page


def test_it_names_the_command_and_the_switch_that_is_off():
    text = _section(1)
    assert "`ragon update --rollback`" in _rows(text)
    assert "`[features] update_rollback`, off by default" in text


def test_every_platform_says_what_is_kept():
    kept = _rows(_section(3).split("**Kept files per platform.**")[1])
    for platform in ("Spark", "AMD Linux", "Mac", "Windows"):
        assert all(kept[platform]), platform


def test_the_review_findings_and_owner_points_stay_open():
    # The note was rejected with these open; closing one means changing the status line too.
    assert "**Not frozen:**" in _section(0)
    findings = _rows(_section(8))
    for finding, issue in (("R1", "#219"), ("R2", "#218"), ("R3", "#198")):
        assert issue in findings[finding][-1], finding
    points = _rows(_section(9))
    assert all(points[str(number)][-1] for number in range(1, 8))


@pytest.mark.parametrize(
    ("section", "required"),
    [
        (
            4,
            (
                "Before an update touches any file",
                "each volume it writes to must have free",
                "the unpacked size of the new generation, plus the saved copies of §3, plus 2 GB",
                "never deletes `previous` to make room",
                "The 2 GB are preallocated",
                "the update stops, nothing has changed",
                "the volume, the space needed and the space free",
            ),
        ),
        (
            5,
            (
                "The default answer is no",
                "lists each node with both versions, the order, what stops",
                "Cancel does nothing",
                "both generations on each node and to the node order",
                "428 `confirmation_required`",
                "409 `stale_confirmation`",
                "Otherwise it returns 403",
            ),
        ),
        (
            6,
            (
                "Accounts and data:** account store, threads, memories, projects",
                "Settings and pairing:** configuration files, node keys",
                "refuses the rollback before anything changes",
                "Every live store is opened read-only",
            ),
        ),
        (
            7,
            (
                "The one admission is the write of HELD",
                "This one is **provisional**",
                "**The confirming read.** Before anything is stopped, read the clock again",
                "This is the **durable confirmation**",
                "Recovery reads no clock",
                "A first HELD proves nothing, so it returns to G",
            ),
        ),
        (
            7,
            (
                "goes on while the machine is suspended and that nobody can set",
                "`CLOCK_BOOTTIME`",
                "`mach_continuous_time`",
                "`QueryInterruptTimePrecise`",
                "the update was committed in another boot",
                "An unknown time only alerts; there is no automatic rollback",
                "stored for people to read, and nothing is decided by it",
                "at 29:59 and at exactly 30:00 the rollback may start",
            ),
        ),
    ],
    ids=(
        "disk-space",
        "confirmation",
        "data-and-accounts",
        "watchdog-deadline",
        "watchdog-clock",
    ),
)
def test_the_spec_keeps_the_required_acceptance_clauses(
    section: int, required: tuple[str, ...]
) -> None:
    text = _section(section)
    for clause in required:
        assert clause in text, f"§{section} is missing: {clause}"


@pytest.mark.parametrize(
    ("section", "required"),
    [
        (
            5,
            (
                "Off, never adopted",
                "Programs and the stashed `VERSION` file restored",
                "with any outstanding service restart reported",
                "Returns `unavailable` if no backup exists",
                "Stop writing the legacy stash at adoption",
                "with no restore or promotion to a generation slot",
                "Off, previously adopted",
                "409 `rollback_disabled`; no legacy restore",
                "At each dispatch, including on resume after reservation",
                "revalidates the currently paired peer and the confirming administrator's current permission",
            ),
        ),
        (
            7,
            (
                "Before CLAIMED or any hold",
                "every service in the plan starts through its guarded entry",
                "each entry answers a test call",
                "the boot recovery job is enabled and able to run",
                "Docker restart policy `no`",
                "refuse starts even when the recovery job fails to run",
                "only the target started by a live `ragon-rescue` holding the transaction lock",
            ),
        ),
        (
            7,
            (
                "writes, moves or restores a file at an old path",
                "write ADOPTING. It comes first",
                "A fence does not stop a writer that already runs",
                "that the old paths still hold exactly the files of G",
                "every program in the finished copy must be of the version that is set up",
                "The copy is checked, not the old paths",
                "No writer is left when this is a later boot than the one in the record",
                "The record names the present boot before the fence is set",
                "G is never deleted on the word of a comparison",
                "that the services answer from the old paths",
                "Another try in the same boot finds that boot in the record and deletes nothing",
                "marked as kept and not in use",
                "writes FALLBACK, starts G and alerts",
                "`removing` before the first file of G is deleted",
                "The files of G never show it",
                "until the old version has answered, `--undo` changes nothing",
                "writes LEAVING, deletes G, puts the start settings back",
                "deletes the record last",
            ),
        ),
    ],
    ids=("admin-migration-and-fleet", "boot-recovery", "set-up"),
)
def test_the_spec_keeps_the_review_safeguards(section: int, required: tuple[str, ...]) -> None:
    text = _section(section)
    for clause in required:
        assert clause in text, f"§{section} is missing: {clause}"


@pytest.mark.parametrize(
    ("issue", "letter", "last_case"),
    [(216, "B", 9), (217, "C", 5), (218, "D", 10), (219, "E", 5)],
)
def test_every_sub_issue_keeps_its_required_cases(issue: int, letter: str, last_case: int) -> None:
    part = _section(10).split(f"**#{issue} (59-{letter})")[1].split("\n**#")[0]
    cases = re.findall(rf"^- ({letter}\d+)\. \S", part, flags=re.MULTILINE)
    assert cases == [f"{letter}{number}" for number in range(1, last_case + 1)]


def test_what_it_says_about_today_is_in_the_tree():
    # §2, §3 and §7 name these; a change to one of them makes the spec stale.
    sources = {
        "ragon-rs/src/update.rs": (".install.lock",),
        "ragon-rs/src/mac_node_update.rs": ("/usr/local/lib/ragon", "ragon.previous"),
        "ragon-rs/src/node_update.rs": ("previous", "current"),
        "install.sh": (".local/share/dreamference/ragon", ".local/share/dreamference/venv"),
        "dreamference/admin/update_power_actions.py": (".rollback", "update.rollback"),
        "ragon-rs/web/policy.json": ("update.rollback",),
    }
    spec = SPEC.read_text(encoding="utf-8")
    for path, names in sources.items():
        text = (REPO / path).read_text(encoding="utf-8")
        for name in names:
            assert name in spec, name
            assert name in text, (path, name)
