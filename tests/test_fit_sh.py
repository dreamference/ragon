"""Tests for scripts/fit/fit.sh, the fit check for macOS and Linux.

Every case runs on a fixture directory (RAGON_FIT_FIXTURES): the real machine is never read.
"""

from __future__ import annotations

import json
import re
import shutil
import subprocess
import sys
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[1]
SCRIPT = ROOT / "scripts" / "fit" / "fit.sh"
FIXTURES = ROOT / "tests" / "fixtures" / "fit"
TABLE = FIXTURES / "fit-table.json"

PLANTED = ["zebra-host-77", "jane", "C02XQ9ZZ1234", "aa:bb:cc:dd:ee:ff", "10.77.88.99"]

# case -> (tier, reason key, memory GB, expectation values or None, next key, disk short)
CASES = {
    "gb10-linux": (
        "full",
        "fc.full",
        128,
        {"read_tps": 2190, "write_tps": 67, "conversations": 10},
        "fc.next_node",
        0,
    ),
    "amd-gfx1151-linux-carveout": ("full", "fc.full", 128, {"read_tps": 335}, "fc.next_node", 0),
    # Tracker #4747: no carve-out of a 64 GB Linux machine starts the default model.
    "amd-gfx1151-linux-64": ("client", "fc.client_memory", 64, None, "fc.next_client", 0),
    "amd-gfx1151-linux-auto2": ("full", "fc.full", 128, {"read_tps": 335}, "fc.next_node", 0),
    "m5max-128-macos26": (
        "full",
        "fc.full",
        128,
        {"read_tps": 934, "write_tps": 80.6, "first_token_2k_s": 2.42, "conversations": 14},
        "fc.next_node",
        0,
    ),
    "m5pro-64-macos26": (
        "entry",
        "fc.entry",
        64,
        {"read_tps": 434, "write_tps": 45.6, "conversations": 4},
        "fc.next_node",
        0,
    ),
    "m4pro-24-macos15": ("client", "fc.client_os", 24, None, "fc.next_client", 0),
    "m2ultra-128-macos27": ("full", "fc.full", 128, {}, "fc.next_node", 0),
    "m2ultra-192-macos27": ("full", "fc.full", 192, {}, "fc.next_node", 0),
    "m1-16-macos26": ("client", "fc.client_chip_m2", 16, None, "fc.next_client", 0),
    "m3-16-macos27": ("client", "fc.client_memory", 16, None, "fc.next_client", 0),
    "m3max-48-macos27": ("entry", "fc.entry_48", 48, {}, "fc.next_node", 0),
    "m3max-64-macos27": ("entry", "fc.entry", 64, {}, "fc.next_node", 0),
    "m3ultra-192-macos27": ("full", "fc.full", 192, {}, "fc.next_node", 0),
    "m4-32-macos27": ("client", "fc.client_memory", 32, None, "fc.next_client", 0),
    "m4pro-48-macos27": ("entry", "fc.entry_48", 48, {}, "fc.next_node", 0),
    "m4pro-64-macos27": ("entry", "fc.entry", 64, {}, "fc.next_node", 0),
    "m4max-128-macos27": ("full", "fc.full", 128, {}, "fc.next_node", 0),
    "m5-32-macos27": ("client", "fc.client_memory", 32, None, "fc.next_client", 0),
    "mac-intel-32-macos15": ("client", "fc.client_chip", 32, None, "fc.next_client", 0),
    "x86-linux-32": ("client", "fc.client_chip", 32, None, "fc.next_client", 0),
    "mac-96gb": ("entry", "fc.entry", 96, {}, "fc.next_node", 0),
    "disk-short": (
        "full",
        "fc.full",
        128,
        {"read_tps": 934, "write_tps": 80.6, "first_token_2k_s": 2.42, "conversations": 14},
        "fc.next_free_disk",
        150,
    ),
    "m5max-128-macos15": ("client", "fc.client_os", 128, None, "fc.next_client", 0),
    "m5pro-48-macos26": ("entry", "fc.entry_48", 48, {}, "fc.next_node", 0),
}

# The one warning of a 48 GB Mac; install.sh says the same words (tests/test_install_mac_node.py).
WARNING_48 = "This Mac has 48 GB of memory: the model fits, but there is little room for a long conversation."
CHIP_M2 = (
    "A Mac node needs an Apple M2 or later chip; this Mac can use Ragon as a client of a node."
)

SHELLS = [s for s in ("sh", "dash") if shutil.which(s)]
KEYS = ("read_tps", "write_tps", "first_token_2k_s", "conversations")


_POSIX_FIT_SH = pytest.mark.skipif(
    sys.platform == "win32",
    reason="scripts/fit/fit.sh is the Linux/macOS POSIX shell fit check (Windows uses fit.ps1)",
)


def _run(case: str, tmp_path: Path, *args: str, shell: str = "sh", prefix: tuple[str, ...] = ()):
    if sys.platform == "win32":
        pytest.skip(
            "scripts/fit/fit.sh is the Linux/macOS POSIX shell fit check (Windows uses fit.ps1)"
        )
    work = tmp_path / case
    shutil.copytree(FIXTURES / case, work)
    shutil.copy(TABLE, work / "fit-table.json")
    env = {"PATH": "/usr/bin:/bin", "RAGON_FIT_FIXTURES": str(work), "HOME": str(tmp_path)}
    return subprocess.run(
        [*prefix, shell, str(SCRIPT), *args],
        capture_output=True,
        text=True,
        env=env,
        timeout=60,
        check=False,
    )


@pytest.mark.parametrize("shell", SHELLS)
@pytest.mark.parametrize("case", sorted(CASES))
def test_the_json_answer_per_case(case, shell, tmp_path):
    tier, reason, memory, expect, next_key, short = CASES[case]
    done = _run(case, tmp_path, "--json", shell=shell)
    assert done.returncode == 0, done.stderr
    got = json.loads(done.stdout)
    assert got["schema"] == 1
    assert got["tier"] == tier
    assert got["reason_key"] == reason
    if reason == "fc.entry_48":
        assert got["warning"] == WARNING_48
    else:
        assert ("warning" in got) == (case == "amd-gfx1151-linux-auto2")
    assert got["facts"]["memory_gb"] == memory
    assert got["next_key"] == next_key
    assert got["disk_short_gb"] == short
    assert got["facts"]["disk_free_gb"] == (
        50 if case == "disk-short" else got["facts"]["disk_free_gb"]
    )
    for key in KEYS:
        cell = got["expect"][key]
        if expect is not None and key in expect:
            assert cell["value"] == expect[key]
            assert cell["kind"] in ("M", "E")
        else:
            assert cell is None
    assert set(got["facts"]) == {
        "os",
        "os_version",
        "chip",
        "gpu_cores",
        "memory_gb",
        "disk_free_gb",
    }


@pytest.mark.parametrize("case", sorted(CASES))
def test_the_text_answer_names_the_tier(case, tmp_path):
    tier = CASES[case][0]
    done = _run(case, tmp_path)
    assert done.returncode == 0, done.stderr
    first, second = done.stdout.splitlines()[:2]
    assert first == "Ragon fit check (release 0.0.0-fixture)"
    assert " · " in second and f"{CASES[case][2]} GB" in second
    words = {"full": "Tier: full node", "entry": "Tier: entry node", "client": "Tier: client only"}
    assert words[tier] in done.stdout
    assert ("What to expect" in done.stdout) == (tier != "client")
    assert ("BIOS GPU carve-out is below 60 GB" in done.stdout) == (
        case == "amd-gfx1151-linux-auto2"
    )
    if case == "amd-gfx1151-linux-auto2":
        assert "factory Auto" in done.stdout


def test_the_text_of_the_full_mac_is_the_spec_text(tmp_path):
    out = _run("m5max-128-macos26", tmp_path).stdout
    assert "  Apple M5 Max, 40-core GPU · 128 GB · macOS 27.2 · 412 GB free" in out
    assert "This Mac runs Ragon as a full node." in out
    assert "reading   about 934 tokens/s   (a 32,000-token prompt in about 34 s)   measured" in out
    assert "writing   about 81 tokens/s   measured" in out
    assert "first word after a short question: about 2.4 s   measured" in out
    assert "conversations at once: about 14   estimated" in out
    assert "(measured on the same chip and memory, 2026-11-30)" in out


def test_unknown_expectations_are_said_not_filled_in(tmp_path):
    out = _run("mac-96gb", tmp_path).stdout
    assert out.count("not measured yet") == 4
    assert "entry node" in out


def test_a_short_disk_keeps_the_tier_and_says_how_much(tmp_path):
    out = _run("disk-short", tmp_path).stdout
    assert "Tier: full node" in out
    assert "Free about 150 GB more disk space first" in out


def test_client_sentences(tmp_path):
    assert (
        "macOS 27.2 or later; this Mac has macOS 15.4. After an update it runs Ragon as a full node."
        in (_run("m5max-128-macos15", tmp_path).stdout)
    )
    assert "macOS 27.2 or later" in _run("m4pro-24-macos15", tmp_path).stdout
    assert "needs at least 48 GB" in _run("m3-16-macos27", tmp_path).stdout
    untested = _run("m3ultra-192-macos27", tmp_path).stdout
    assert "Untested chip: " in untested and "has not been tested on M2, M3 and M4 Macs" in untested
    assert "ntested chip" not in _run("m5max-128-macos26", tmp_path).stdout
    assert "does not run on this chip yet" in _run("x86-linux-32", tmp_path).stdout


@pytest.mark.parametrize("case", sorted(CASES))
@pytest.mark.parametrize("args", [(), ("--json",)])
def test_no_planted_identifier_reaches_the_output(case, args, tmp_path):
    done = _run(case, tmp_path, *args)
    for planted in PLANTED:
        assert planted not in done.stdout, planted
        assert planted not in done.stderr, planted
    assert str(tmp_path) not in done.stdout + done.stderr
    assert not re.search(r"/(home|Users)/", done.stdout + done.stderr)


def _read_fixture_file(path: Path) -> str:
    raw = path.read_text()
    candidate = path.parent / raw.strip()
    if "\n" not in raw and candidate.is_file():
        return candidate.read_text()
    return raw


def test_the_fixtures_really_plant_the_identifiers():
    for case in CASES:
        text = "".join(_read_fixture_file(p) for p in (FIXTURES / case).iterdir())
        for planted in PLANTED:
            assert planted in text, (case, planted)


@_POSIX_FIT_SH
def test_an_unknown_fact_never_raises_the_tier(tmp_path):
    work = tmp_path / "bare"
    shutil.copytree(FIXTURES / "m5max-128-macos26", work)
    (work / "memsize").unlink()
    shutil.copy(TABLE, work / "fit-table.json")
    env = {"PATH": "/usr/bin:/bin", "RAGON_FIT_FIXTURES": str(work), "HOME": str(tmp_path)}
    done = subprocess.run(
        ["sh", str(SCRIPT), "--json"], capture_output=True, text=True, env=env, check=False
    )
    got = json.loads(done.stdout)
    assert got["tier"] == "client"
    assert got["facts"]["memory_gb"] is None
    assert got["reason_key"] == "fc.client_memory_unknown"


@_POSIX_FIT_SH
def test_an_unknown_argument_is_refused():
    done = subprocess.run(
        ["sh", str(SCRIPT), "--bogus"], capture_output=True, text=True, check=False
    )
    assert done.returncode == 2


def test_the_script_has_no_network_command():
    text = SCRIPT.read_text(encoding="utf-8")
    for word in ("curl", "wget", "/dev/tcp", "/dev/udp", "ssh ", "ping "):
        assert word not in text, word
    assert not re.search(r"(^|[\s;|&(])(nc|ncat|netcat|telnet|ftp)(\s|$)", text, re.M)


def test_the_script_reads_no_identity_source():
    text = SCRIPT.read_text(encoding="utf-8")
    for word in (
        "hostname",
        "whoami",
        "system_profiler",
        "ifconfig",
        "ip addr",
        "IOPlatformSerialNumber",
        "id -un",
    ):
        assert word not in text, word


def test_the_answer_comes_in_a_network_namespace_with_no_interface(tmp_path):
    if not shutil.which("unshare"):
        pytest.skip("unshare is not installed")
    probe = subprocess.run(["unshare", "-rn", "true"], capture_output=True, check=False)
    if probe.returncode != 0:
        pytest.skip("unshare -rn is not allowed here (no user namespaces)")
    done = _run("gb10-linux", tmp_path, "--json", prefix=("unshare", "-rn"))
    assert done.returncode == 0, done.stderr
    assert json.loads(done.stdout)["tier"] == "full"


@_POSIX_FIT_SH
def test_the_table_reader_uses_the_embedded_table_without_fixtures_table(tmp_path):
    work = tmp_path / "embedded"
    shutil.copytree(FIXTURES / "m5max-128-macos26", work)
    env = {"PATH": "/usr/bin:/bin", "RAGON_FIT_FIXTURES": str(work), "HOME": str(tmp_path)}
    done = subprocess.run(
        ["sh", str(SCRIPT), "--json"], capture_output=True, text=True, env=env, check=False
    )
    got = json.loads(done.stdout)
    assert got["tier"] == "full"
    assert got["expect"]["read_tps"]["value"] == 934


def _variant(base: str, tmp_path: Path, **files: str) -> dict:
    if sys.platform == "win32":
        pytest.skip(
            "scripts/fit/fit.sh is the Linux/macOS POSIX shell fit check (Windows uses fit.ps1)"
        )
    work = tmp_path / "variant"
    shutil.copytree(FIXTURES / base, work)
    shutil.copy(TABLE, work / "fit-table.json")
    for name, text in files.items():
        (work / name).write_text(text, encoding="utf-8")
    env = {"PATH": "/usr/bin:/bin", "RAGON_FIT_FIXTURES": str(work), "HOME": str(tmp_path)}
    done = subprocess.run(["sh", str(SCRIPT)], capture_output=True, text=True, env=env, check=False)
    as_json = subprocess.run(
        ["sh", str(SCRIPT), "--json"], capture_output=True, text=True, env=env, check=False
    )
    return {"text": done.stdout, "json": json.loads(as_json.stdout)}


def test_a_short_disk_still_points_to_the_node_install(tmp_path):
    out = _run("disk-short", tmp_path).stdout
    assert "Next: install the node" in out
    assert "install the client" not in out


def test_an_old_macos_on_a_small_mac_does_not_promise_a_node(tmp_path):
    got = _variant("m5max-128-macos15", tmp_path, memsize=str(32 * 1073741824) + "\n")
    assert "After an update it can use Ragon as a client of a node." in got["text"]
    got = _variant("m5max-128-macos15", tmp_path / "b", sw_vers="\n")
    assert "its macOS version could not be read" in got["text"]


def test_the_macos_floor_is_27_2_and_compares_major_and_minor(tmp_path):
    for i, version in enumerate(("26.4", "27.1")):
        got = _variant("m5max-128-macos26", tmp_path / f"r{i}", sw_vers=f"{version}\n")
        assert "The Mac engine needs macOS 27.2 or later" in got["text"]
        assert got["json"]["tier"] == "client"
    for i, version in enumerate(("27.2", "27.2.1", "28.0")):
        got = _variant("m5max-128-macos26", tmp_path / f"a{i}", sw_vers=f"{version}\n")
        assert "The Mac engine needs" not in got["text"]
        assert got["json"]["tier"] == "full"


@pytest.mark.parametrize("gb", [16, 24, 32, 36])
def test_the_install_by_hand_is_offered_only_where_the_model_fits(tmp_path, gb):
    """#2357: below 32 GB a Mac cannot serve the model, so the fit check does not offer it."""
    got = _variant("m5-32-macos27", tmp_path, memsize=f"{gb * 1073741824}\n")
    assert got["json"]["tier"] == "client"
    assert ("installed as a node by hand" in got["text"]) == (gb >= 32)


def test_a_reading_under_the_smallest_step_is_not_unknown_memory(tmp_path):
    got = _variant("m5max-128-macos26", tmp_path, memsize=str(8 * 1073741824) + "\n")
    assert got["json"]["facts"]["memory_gb"] == 0
    assert "Under 16 GB is not enough" in got["text"]
    assert "under 16 GB" in got["text"]


def test_older_apple_silicon_below_the_floor_says_why_in_one_clean_sentence(tmp_path):
    gib = 1073741824
    got = _variant("m3-16-macos27", tmp_path)
    assert (
        "16 GB is not enough to hold the model with room to work: older Apple silicon needs at "
        "least 48 GB for the full context. This Mac can use Ragon as a client of a node."
    ) in got["text"]
    # a known reading under the smallest step names the floor too
    small = _variant("m3-16-macos27", tmp_path / "s", memsize=str(8 * gib) + "\n")
    assert small["json"]["facts"]["memory_gb"] == 0
    assert small["json"]["tier"] == "client"
    assert "needs at least 48 GB" in small["text"]
    # no reading at all keeps the unknown-memory reason, with no floor
    none = _variant("m3-16-macos27", tmp_path / "n", memsize="\n")
    assert "could not be read" in none["text"]
    assert "needs at least" not in none["text"]


def test_an_m1_is_a_client_at_any_memory_and_macos(tmp_path):
    """The release's engine does not start on M1: the installer refuses them at any memory."""
    gib = 1073741824
    i = 0
    for chip in ("Apple M1", "Apple M1 Ultra"):
        for gb in (16, 48, 64, 192):
            for macos in ("15.1", "27.2"):
                i += 1
                got = _variant(
                    "m1-16-macos26",
                    tmp_path / f"c{i}",
                    cpu_brand=chip + "\n",
                    memsize=str(gb * gib) + "\n",
                    sw_vers=macos + "\n",
                )
                assert got["json"]["tier"] == "client", (chip, gb, macos)
                assert got["json"]["reason_key"] == "fc.client_chip_m2", (chip, gb, macos)
                assert CHIP_M2 in got["text"], (chip, gb, macos)
                assert "After an update" not in got["text"], (chip, gb, macos)


@pytest.mark.parametrize(
    ("gb", "macos", "reason"),
    [(32, "27.2", "fc.client_memory"), (128, "27.1", "fc.client_os")],
)
def test_m2_needs_both_48_gb_and_macos_27_2(tmp_path, gb, macos, reason):
    got = _variant(
        "m2ultra-128-macos27",
        tmp_path,
        memsize=f"{gb * 1073741824}\n",
        sw_vers=f"{macos}\n",
    )
    assert got["json"]["tier"] == "client"
    assert got["json"]["reason_key"] == reason


def test_a_48_gb_mac_is_a_node_with_the_same_warning_from_m3_on(tmp_path):
    gib = 1073741824
    for i, chip in enumerate(("Apple M3 Max", "Apple M4 Pro", "Apple M5 Pro", "Apple M6 Pro")):
        got = _variant(
            "m3-16-macos27", tmp_path / f"c{i}", cpu_brand=chip + "\n", memsize=str(48 * gib) + "\n"
        )
        assert got["json"]["tier"] == "entry", chip
        assert got["json"]["warning"] == WARNING_48, chip
        assert "Tier: entry node" in got["text"], chip
        assert f"Warning: {WARNING_48}" in got["text"], chip
        assert "Next: install the node" in got["text"], chip
        assert "under study" not in got["text"] and "client" not in got["text"], chip


def test_a_48_gb_mac_on_an_old_macos_hears_of_the_little_room_too(tmp_path):
    got = _variant("m5pro-48-macos26", tmp_path, sw_vers="15.1\n")
    assert got["json"]["reason_key"] == "fc.client_os"
    assert (
        "After an update it runs Ragon as an entry node, with little room for a long conversation."
    ) in got["text"]


def test_48_gb_that_is_not_a_mac_stays_a_client(tmp_path):
    got = _variant(
        "amd-gfx1151-linux-64", tmp_path, vram="0\n", meminfo=f"MemTotal: {48 * 1048576} kB\n"
    )
    assert got["json"]["facts"]["memory_gb"] == 48
    assert got["json"]["reason_key"] == "fc.client_memory"
    assert "This Mac" not in got["text"]


def test_the_post_update_tier_follows_the_memory_floor(tmp_path):
    gib = 1073741824
    old = _variant("m3-16-macos27", tmp_path / "a", sw_vers="15.1\n", memsize=str(24 * gib) + "\n")
    assert "After an update it can use Ragon as a client of a node." in old["text"]
    big = _variant("m3-16-macos27", tmp_path / "b", sw_vers="15.1\n", memsize=str(64 * gib) + "\n")
    assert "After an update it runs Ragon as an entry node." in big["text"]


def test_an_entry_node_on_older_silicon_does_not_claim_the_full_speed(tmp_path):
    gib = 1073741824
    got = _variant("m3-16-macos27", tmp_path, memsize=str(64 * gib) + "\n")
    assert got["json"]["tier"] == "entry"
    assert "using the older Apple silicon mode" in got["text"]
    assert "the same speed per conversation as the 128 GB model" not in got["text"]


def test_an_untested_chip_is_named_and_gets_no_figure(tmp_path):
    for i, chip in enumerate(("Apple M3 Ultra", "Apple M4 Pro")):
        size = str((48, 128)[i] * 1073741824) + "\n"
        got = _variant("m3-16-macos27", tmp_path / f"c{i}", cpu_brand=chip + "\n", memsize=size)
        assert got["json"]["untested"] is True, chip
        assert "Untested chip: " in got["text"] and "asks you to confirm" in got["text"], chip
        assert "tokens/s" not in got["text"] and "supported" not in got["text"].lower(), chip
        assert set(got["json"]["expect"].values()) == {None}, chip
    tested = _variant("m5max-128-macos26", tmp_path / "m5")
    assert "untested" not in tested["json"] and "ntested" not in tested["text"]


def test_later_chip_generations_are_full_speed_like_the_installer(tmp_path):
    for i, chip in enumerate(("Apple M6 Max", "Apple M12 Max")):
        got = _variant("m5max-128-macos26", tmp_path / f"c{i}", cpu_brand=chip + "\n")
        assert got["json"]["tier"] == "full", chip
        assert got["json"]["speed"] == "full", chip
        assert "ntested chip" not in got["text"], chip


def test_video_memory_is_added_only_on_the_ryzen_ai_max(tmp_path):
    got = _variant("x86-linux-32", tmp_path, vram=str(96 * 1073741824) + "\n")
    assert got["json"]["facts"]["memory_gb"] == 32
    assert got["json"]["tier"] == "client"


def test_a_client_is_not_told_to_free_disk(tmp_path):
    got = _variant(
        "m4pro-24-macos15",
        tmp_path,
        df="Filesystem 1024-blocks Used Available Capacity Mounted on\nx 100 0 1048576 1% /\n",
    )
    assert got["json"]["disk_short_gb"] == 0
    assert "Free about" not in got["text"]


def test_a_filesystem_name_with_a_space_does_not_shift_the_free_figure(tmp_path):
    got = _variant(
        "m5max-128-macos26",
        tmp_path,
        df="Filesystem 1024-blocks Used Available Capacity Mounted on\nnas share 976490576 1 314572800 5% /mnt\n",
    )
    assert got["json"]["facts"]["disk_free_gb"] == 300
