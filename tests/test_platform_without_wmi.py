"""The suite's Windows processes never start Python's WMI helper thread (it can close any handle)."""

import os
import subprocess
import sys
from pathlib import Path

import pytest

# Holding the loader lock keeps a new thread from starting, so a WMI query always times out here
# and its helper thread runs after its caller has left.
PROBE = """
import ctypes, sys, time, winreg
queries = []
sys.addaudithook(lambda event, args: queries.append(args) if event == "_wmi.exec_query" else None)
import conftest
import platform
ntdll, cookie = ctypes.WinDLL("ntdll"), ctypes.c_void_p()
assert ntdll.LdrLockLoaderLock(0, None, ctypes.byref(cookie)) == 0
platform._uname_cache = None
machine = platform.machine()
assert ntdll.LdrUnlockLoaderLock(0, cookie) == 0
time.sleep(1)
where = r"SYSTEM\\CurrentControlSet\\Control\\Session Manager\\Environment"
with winreg.OpenKey(winreg.HKEY_LOCAL_MACHINE, where) as key:
    real = winreg.QueryValueEx(key, "PROCESSOR_ARCHITECTURE")[0]
assert platform.version().split(".")[0].isdigit()
print("queries", len(queries), "machine", machine, "real", real)
"""


@pytest.mark.skipif(sys.platform != "win32", reason="Python asks WMI on Windows only")
@pytest.mark.skipif(sys.version_info >= (3, 13, 4), reason="Python repaired the helper thread")
def test_a_wmi_time_out_cannot_reach_the_suite_and_the_machine_is_still_right():
    tests = Path(__file__).parent
    done = subprocess.run(
        [sys.executable, "-c", PROBE],
        env={**os.environ, "PYTHONPATH": os.pathsep.join((str(tests), str(tests.parent)))},
        # `-c` puts the working folder first on the path, and the repository's root holds its own
        # `conftest.py`: from there the probe would import that one and not the suite's guard.
        cwd=tests,
        capture_output=True,
        text=True,
        timeout=120,
    )
    assert done.returncode == 0, (done.returncode, done.stdout, done.stderr)
    queries, machine, real = done.stdout.split()[-5::2]
    assert (queries, machine) == ("0", real)
