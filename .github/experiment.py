"""Temporary: many real updates, each of files nobody has seen before."""
import os, re, subprocess, sys, tempfile, time
from pathlib import Path

old, new, times = Path(sys.argv[1]), Path(sys.argv[2]), int(sys.argv[3])
failed = retried = 0
for i in range(times):
    with tempfile.TemporaryDirectory(ignore_cleanup_errors=True) as d:
        a, b = Path(d) / "old.exe", Path(d) / "new.exe"
        a.write_bytes(old.read_bytes() + os.urandom(16))
        b.write_bytes(new.read_bytes() + os.urandom(16))
        start = time.monotonic()
        env = {**os.environ, "TEMP": d, "TMP": d}
        r = subprocess.run([sys.executable, ".github/try-update.py", a, b], env=env, capture_output=True, text=True)
        bad = r.returncode != 0
        failed += bad
        retried += "experiment:" in r.stdout + r.stderr
        print(f"RUN {i} {'FAILED' if bad else 'passed'} {time.monotonic() - start:.1f}s", flush=True)
        if bad or "experiment:" in r.stdout + r.stderr:
            print(r.stdout[-1500:], r.stderr[-2500:], flush=True)
        subprocess.run(["taskkill", "/F", "/IM", "hon-gui.exe"], capture_output=True)
        time.sleep(1)
print(f"SUMMARY {os.environ.get('NAME')}: {failed} of {times} failed, {retried} retried")
