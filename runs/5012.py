"""Run the packaged direct-node notice spec with the staged Playwright tools."""

import hashlib
import json
import os
import platform
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

from native_candidate import Blocked, candidate, need, run


def check_builds(receipt, head, target, packages):
    """Require the installed candidate and both matching package receipts."""
    if (
        receipt.get("node_head") != head
        or receipt.get("node_platform") != target
        or receipt.get("discovery") != "unavailable"
    ):
        raise ValueError("need a matching installed candidate and an isolated direct network")
    if receipt.get("updated_head") != head:
        raise ValueError("the matching desktop package must come from the candidate")
    for role, path in packages.items():
        with path.open("rb") as binary:
            digest = hashlib.file_digest(binary, "sha256").hexdigest()
        if receipt.get(f"{role}_sha256") != digest:
            raise ValueError(f"{role} executable differs from its package receipt")


def check(target):
    """Drive three packaged client starts on a disposable desktop profile."""
    if (target, platform.system()) not in {("mac", "Darwin"), ("windows", "Windows")}:
        raise Blocked(f"book a native {target} desktop session")
    if need("RUN_PLATFORM") != target:
        raise ValueError("RUN_PLATFORM does not match the native wrapper")
    root, head, _ = candidate()
    need("RAGON_NATIVE_BOOKING")
    node = need("RAGON_RUN_UPDATE_NODE")
    packages = {
        "current": Path(need("RAGON_GATE_APP")).resolve(),
        "updated": Path(need("RAGON_RUN_UPDATED_APP")).resolve(),
    }
    receipt_path = Path(need("RAGON_5012_RECEIPT"))
    dependencies = Path(need("RAGON_5012_NODE_MODULES")).resolve()
    playwright = dependencies / "@playwright" / "test" / "cli.js"
    node_binary = shutil.which("node")
    if (
        not node_binary
        or not playwright.is_file()
        or not all(p.is_file() for p in packages.values())
    ):
        raise Blocked("stage both desktop packages and the checkout's Playwright dependencies")
    if not receipt_path.is_file():
        raise Blocked("stage the installed-node and desktop build receipt")
    check_builds(json.loads(receipt_path.read_text(encoding="utf-8")), head, target, packages)

    with tempfile.TemporaryDirectory(prefix="ragon-5012-") as directory:
        work = Path(directory)
        electron = work / "desktop" / "electron"
        shutil.copytree(
            root / "desktop" / "electron",
            electron,
            ignore=shutil.ignore_patterns("node_modules", "dist", "out", "results"),
        )
        shutil.copytree(dependencies, electron / "node_modules", symlinks=True)
        for name in ("5012.e2e.ts", "5012-observe.mjs"):
            shutil.copy2(Path(__file__).with_name(name), electron / "e2e")
        env = os.environ | {
            "RAGON_RUN_UPDATE_NODE": node,
            "RAGON_GATE_APP": str(packages["current"]),
            "RAGON_RUN_UPDATED_APP": str(packages["updated"]),
            "CI": "1",
            "TMPDIR": directory,
            "TEMP": directory,
            "TMP": directory,
        }
        env.pop("RAGON_MCP_SIGNIN_E2E", None)
        checked = subprocess.run(
            [
                node_binary,
                str(playwright),
                "test",
                "--config=e2e/playwright.config.ts",
                "5012.e2e.ts",
                "--workers=1",
                "--retries=0",
                "--trace=off",
                "--reporter=json",
            ],
            cwd=electron,
            env=env,
            capture_output=True,
            timeout=360,
            check=False,
        )
        report = json.loads(checked.stdout)
        if checked.returncode or report["stats"]["expected"] != 1 or report["stats"]["skipped"]:
            raise ValueError(
                "packaged notice must appear on, stay absent off and stay absent at parity"
            )
        print("PASS direct node notice on, off and at matching version")


if __name__ == "__main__":
    raise SystemExit(run(5012, "two-nodes,screen", lambda: check(sys.argv[1])))
