"""Verify that the Google service smoke detects specific failures in disposable copies."""

import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path
from typing import Final

FIXTURE: Final[Path] = Path(__file__).resolve().parent
ROOT: Final[Path] = FIXTURE.parents[2]
CONTROLS: Final = (
    (
        "readiness Host",
        "fixture/smoke.py",
        'urllib.request.Request(f"{url}/status", headers={"Host": "localhost"})',
        'urllib.request.Request(f"{url}/status")',
        ("HTTP Error 403", "RuntimeError: Staged Google container did not answer /status"),
    ),
    (
        "CLI Host",
        "fixture/smoke.py",
        '        request.add_unredirected_header("Host", "localhost")\n',
        "",
        ("AssertionError: ('status',", "requests for ", " are not accepted"),
    ),
    (
        "staged reader import",
        "dreamference/chat/google_service.py",
        'STAGED_READER: Final[str] = "google_workspace_reader.py"',
        'STAGED_READER: Final[str] = "missing_workspace_reader.py"',
        ("ModuleNotFoundError: No module named 'google_workspace_reader'",),
    ),
    (
        "staged upload import",
        "dreamference/chat/google_service.py",
        'STAGED_UPLOAD: Final[str] = "google_drive_upload.py"',
        'STAGED_UPLOAD: Final[str] = "missing_drive_upload.py"',
        ("ModuleNotFoundError: No module named 'google_drive_upload'",),
    ),
    (
        "status result",
        "dreamference/chat/gmail_search_service.py",
        '"connected": connected,',
        '"connected": False,',
        ('assert status["connected"] is True',),
    ),
    (
        "search result",
        "dreamference/chat/gmail_search_service.py",
        "return data[0].split()",
        "return []",
        ("assert matches == {",),
    ),
    (
        "read body",
        "dreamference/chat/gmail_search_service.py",
        '"body": cls._extract_text(parsed)[:MAX_BODY_CHARACTERS],',
        '"body": "",',
        ('assert message["body"].strip() == BODY',),
    ),
)


def main() -> None:
    """Run each mutated fixture with the installed CLI and require the expected failure."""
    ignore = shutil.ignore_patterns("__pycache__")
    for name, relative_path, original, broken, expected_messages in CONTROLS:
        with tempfile.TemporaryDirectory(prefix="ragon-google-control-") as directory:
            copy = Path(directory)
            shutil.copytree(ROOT / "dreamference", copy / "dreamference", ignore=ignore)
            shutil.copytree(FIXTURE, copy / "fixture", ignore=ignore)
            target = copy / relative_path
            source = target.read_text(encoding="utf-8")
            assert source.count(original) == 1, (name, relative_path)
            target.write_text(source.replace(original, broken), encoding="utf-8")
            result = subprocess.run(
                [sys.executable, str(copy / "fixture" / "smoke.py")],
                cwd=copy,
                env={**os.environ, "PYTHONPATH": directory},
                capture_output=True,
                text=True,
                timeout=150,
                check=False,
            )
            output = result.stdout + result.stderr
            assert result.returncode == 1 and all(
                message in output for message in expected_messages
            ), (name, result.returncode, output)
            print(f"Negative control {name}: smoke failed as expected", flush=True)


if __name__ == "__main__":
    main()
