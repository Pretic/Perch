"""Run each parser separately on Linux, reporting per-process peak RSS via wait4."""
from pathlib import Path
import os
import sys
import subprocess

folder = Path(__file__).parent
for file in sorted((folder/'fixtures').glob('*')):
    with subprocess.Popen([folder/'target/release/parse-checks',file.name]) as p:
        pid, status, ru = os.wait4(p.pid,0)
        p.returncode = os.waitstatus_to_exitcode(status)
        if p.returncode:
            sys.exit(p.returncode)
        print(f"Peak RSS per process: {ru.ru_maxrss} KiB", flush=True)
