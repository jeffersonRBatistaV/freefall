"""The seven everyday cases in the real Windows app (tests/windows_cases/run.py), one by one.

Opt in with FREEFALL_CASES=1: they need a debug build of the app and a browser."""

import os
import subprocess
import sys
from pathlib import Path

import pytest

NAMES = ["correo", "video", "cita", "calendario", "archivos", "ajuste", "mensaje"]
RUN = Path(__file__).parent / "windows_cases" / "run.py"

pytestmark = [
    pytest.mark.skipif(sys.platform != "win32" or not os.environ.get("FREEFALL_CASES"), reason="set FREEFALL_CASES=1 on Windows"),
    pytest.mark.timeout_s(200),
]


@pytest.mark.parametrize("name", NAMES)
def test_case(name):
    got = subprocess.run([sys.executable, str(RUN), name], capture_output=True, text=True, encoding="utf-8", errors="replace")
    assert got.returncode == 0, got.stdout + got.stderr
