"""Temporary: many real updates, each of files nobody has seen before."""
import os, subprocess, sys, tempfile, time
from pathlib import Path

old, new, times = Path(sys.argv[1]), Path(sys.argv[2]), int(sys.argv[3])
failed = in_use = 0
for i in range(times):
    with tempfile.TemporaryDirectory(ignore_cleanup_errors=True) as d:
        a, b, said = Path(d) / "old.exe", Path(d) / "new.exe", Path(d) / "said"
        a.write_bytes(old.read_bytes() + os.urandom(16))
        b.write_bytes(new.read_bytes() + os.urandom(16))
        env = {**os.environ, "TEMP": d, "TMP": d}
        with said.open("w") as out:
            try:
                bad = subprocess.run([sys.executable, ".github/try-update.py", a, b], env=env, stdout=out, stderr=out, timeout=90).returncode != 0
            except subprocess.TimeoutExpired:
                bad = True
        text = said.read_text(errors="replace")
        held = "experiment:" in text
        failed += bad
        in_use += held
        print(f"RUN {i} {'FAILED' if bad else 'passed'} {'held' if held else ''}", flush=True)
        if bad or held:
            print(text[-4000:], flush=True)
        subprocess.run(["taskkill", "/F", "/IM", "hon-gui.exe"], capture_output=True)
        time.sleep(1)
print(f"SUMMARY {os.environ.get('NAME')}: {failed} of {times} failed, {in_use} held")
