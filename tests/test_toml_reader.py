"""The Python and the Rust parts read a configuration file alike, as TOML 1.1 (tracker issue 1225).

ragon-rs/desk/tests/toml_vectors.rs reads the same cases with the Rust parser.
"""

import datetime
import json
import os
import subprocess
import sys
from pathlib import Path
from typing import Any, Final

import pytest

from dreamference import toml_reader
from dreamference.accounts.accounts_service import AccountsService
from dreamference.config.config_file_storage_manager import ConfigFileStorageManager
from dreamference.config.setup_logging import telemetry_enabled
from dreamference.night_shift.night_shift_settings import NightShiftSettings

REPO: Final[Path] = Path(__file__).resolve().parent.parent
DESK_BIN: Final[Path] = REPO / "ragon-rs/desk-env/bin"
CASES: Final[dict[str, list[dict[str, Any]]]] = json.loads(
    (REPO / "ragon-rs/vectors/toml-1-1.json").read_text(encoding="utf-8")
)
SWITCH_ON: Final[str] = "[features]\n{name} = true\nother = {{ enabled = true, }}\n"


def _plain(value: Any) -> Any:
    """The value as the case file writes it: a date or a time is its text."""
    if isinstance(value, dict):
        return {key: _plain(item) for key, item in value.items()}
    if isinstance(value, list):
        return [_plain(item) for item in value]
    return value.isoformat() if isinstance(value, datetime.date | datetime.time) else value


@pytest.mark.parametrize("case", CASES["valid"], ids=lambda case: case["name"])
def test_a_valid_text_has_the_values_of_the_case(case: dict[str, Any], tmp_path: Path) -> None:
    assert _plain(toml_reader.loads(case["toml"])) == case["values"]
    path = tmp_path / "config.toml"
    # The case's own bytes: text mode on Windows would end its CRLF lines with CRCRLF (#3865).
    path.write_bytes(case["toml"].encode("utf-8"))
    with path.open("rb") as stream:
        assert _plain(toml_reader.load(stream)) == case["values"]
    assert _plain(ConfigFileStorageManager.parse_config_file(path)) == case["values"]


@pytest.mark.parametrize("case", CASES["invalid"], ids=lambda case: case["name"])
def test_an_invalid_text_is_refused(case: dict[str, Any]) -> None:
    with pytest.raises(toml_reader.TOMLDecodeError):
        toml_reader.loads(case["toml"])


def test_the_desk_bundle_holds_the_same_reader() -> None:
    package = REPO / "dreamference/toml_reader.py"
    assert (DESK_BIN / "toml_reader.py").read_bytes() == package.read_bytes()


def test_a_comma_in_one_table_does_not_switch_another_setting_off(tmp_path: Path) -> None:
    """Two Python readers of files that the Rust side reads too."""
    path = tmp_path / "config.toml"
    path.write_text(
        "[accounts]\nshared_throttle = true\nx = { y = 1, }\n[night]\nstart = 22:30\n",
        encoding="utf-8",
    )
    assert AccountsService.shared_throttle_enabled(path) is True
    assert NightShiftSettings.read_table(path) == {"start": datetime.time(22, 30)}


def test_a_comma_in_one_table_does_not_switch_telemetry_off(tmp_path: Path) -> None:
    (tmp_path / "config.toml").write_text(SWITCH_ON.format(name="telemetry"), encoding="utf-8")
    assert telemetry_enabled({"CODEX_HOME": str(tmp_path)}) is True


@pytest.mark.parametrize(
    ("folder", "call", "name"),
    [
        ("ragon-rs/desk-env/bin", "desk_tool.extended_office_discovery()", "desk_office"),
        ("scripts", "jetbrains_offline_install.enabled(CONFIG)", "jetbrains_plugin"),
    ],
)
@pytest.mark.parametrize("on", [True, False])
def test_the_programs_outside_the_package_read_the_switch(
    tmp_path: Path, folder: str, call: str, name: str, on: bool
) -> None:
    """Each runs on its own, isolated from the `dreamference` package."""
    text = SWITCH_ON.format(name=name)
    (tmp_path / "config.toml").write_text(text if on else text.replace("= true\no", "= false\no"))
    module = call.split(".")[0]
    code = (
        "import sys; from pathlib import Path\n"
        f"sys.path.insert(0, {str(REPO / folder)!r})\n"
        f"import {module}\n"
        f"CONFIG = Path({str(tmp_path / 'config.toml')!r})\n"
        f"{module}.ROOT = CONFIG.parent / 'desk'\n"
        f"print({call})\n"
    )
    done = subprocess.run(
        [sys.executable, "-I", "-c", code],
        capture_output=True,
        text=True,
        check=False,
        env={**os.environ, "HOME": str(tmp_path)},
        cwd=tmp_path,
    )
    assert (done.stdout.strip(), done.returncode) == (str(on), 0), done.stderr
