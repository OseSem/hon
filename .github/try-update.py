"""Updates a real hon-gui on Windows: starts OLD, clicks "Update to 99.0.0" and "Restart to
update" in its window, and checks that NEW took its place and runs. CI builds both with
HON_LATEST_RELEASE_URL pointing here, so nothing has to be released.

    python .github/try-update.py OLD.exe NEW.exe
"""

import ctypes
import hashlib
import http.server
import io
import json
import os
import subprocess
import sys
import tempfile
import threading
import time
import zipfile
from ctypes import wintypes
from pathlib import Path

PORT = 8977
ARCHIVE = "hon-gui-x86_64-pc-windows-msvc.zip"
# The middle of the sidebar's update button, from the window's bottom left corner.
BUTTON = (95, 69)

user32 = ctypes.WinDLL("user32")
kernel32 = ctypes.WinDLL("kernel32")
kernel32.OpenProcess.restype = wintypes.HANDLE
kernel32.QueryFullProcessImageNameW.argtypes = [
    wintypes.HANDLE, wintypes.DWORD, wintypes.LPWSTR, ctypes.POINTER(wintypes.DWORD)
]
kernel32.CloseHandle.argtypes = [wintypes.HANDLE]
user32.PostMessageW.argtypes = [wintypes.HWND, wintypes.UINT, wintypes.WPARAM, wintypes.LPARAM]
EnumProc = ctypes.WINFUNCTYPE(wintypes.BOOL, wintypes.HWND, wintypes.LPARAM)


def program(pid):
    """The path a process runs from; None when it's gone."""
    process = kernel32.OpenProcess(0x1000, False, pid)
    if not process:
        return None
    path, size = ctypes.create_unicode_buffer(1024), wintypes.DWORD(1024)
    found = kernel32.QueryFullProcessImageNameW(process, 0, path, ctypes.byref(size))
    kernel32.CloseHandle(process)
    return Path(path.value) if found else None


def window(exe, not_pid=None):
    """(window, process id) of hon's window, run from `exe`."""
    found = []

    def visit(hwnd, _):
        title, pid = ctypes.create_unicode_buffer(64), wintypes.DWORD()
        user32.GetWindowTextW(hwnd, title, 64)
        user32.GetWindowThreadProcessId(hwnd, ctypes.byref(pid))
        shown = title.value == "hon" and user32.IsWindowVisible(hwnd)
        if shown and pid.value != not_pid and program(pid.value) == exe:
            found.append((hwnd, pid.value))
        return True

    user32.EnumWindows(EnumProc(visit), 0)
    return found[0] if found else None


def click(hwnd):
    area = wintypes.RECT()
    user32.GetClientRect(hwnd, ctypes.byref(area))
    scale = user32.GetDpiForWindow(hwnd) / 96
    x, y = int(BUTTON[0] * scale), int(area.bottom - BUTTON[1] * scale)
    for message, buttons in [(0x200, 0), (0x201, 1), (0x202, 0)]:  # move, down, up
        user32.PostMessageW(hwnd, message, buttons, y << 16 | x)
        time.sleep(0.1)


def wait(what, ready, seconds=60, meanwhile=lambda: None):
    """Waits for `ready`, which mustn't open hon-gui.exe: Python would keep it from moving."""
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        if got := ready():
            print(f"ok: {what}", flush=True)
            return got
        meanwhile()
        time.sleep(0.5)
    log.seek(0)
    sys.exit(f"failed: {what}, not within {seconds} seconds. hon said:\n{log.read()}")


# What hon warns about, to show when something fails.
log = tempfile.TemporaryFile("w+", encoding="utf-8", errors="replace")


def main(old, new):
    user32.SetProcessDpiAwarenessContext(ctypes.c_void_p(-4))
    packed = io.BytesIO()
    with zipfile.ZipFile(packed, "w", zipfile.ZIP_DEFLATED, compresslevel=1) as z:
        z.write(new, "hon-gui.exe")
    packed = packed.getvalue()
    here = f"http://127.0.0.1:{PORT}"
    latest = {
        "tag_name": "v99.0.0",
        "html_url": here,
        "assets": [{
            "name": ARCHIVE,
            "size": len(packed),
            "browser_download_url": f"{here}/{ARCHIVE}",
            "digest": f"sha256:{hashlib.sha256(packed).hexdigest()}",
        }],
    }
    asked = []

    class Release(http.server.BaseHTTPRequestHandler):
        def do_GET(self):
            asked.append(self.path)
            body = packed if self.path.endswith(".zip") else json.dumps(latest).encode()
            self.send_response(200)
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

    server = http.server.ThreadingHTTPServer(("127.0.0.1", PORT), Release)
    threading.Thread(target=server.serve_forever, daemon=True).start()

    folder = Path(tempfile.mkdtemp()).resolve()
    home, app = folder / "home", folder / "app"
    home.mkdir()
    app.mkdir()
    (home / "gui.json").write_text('{"covers": false}')
    exe = app / "hon-gui.exe"
    exe.write_bytes(old.read_bytes())

    def version():
        return subprocess.check_output([exe, "--version"], text=True, timeout=60).strip()

    was = version()
    assert was.startswith("hon-gui ") and was != "hon-gui 99.0.0", was
    hon = subprocess.Popen([exe], env={**os.environ, "HON_HOME": str(home)}, stderr=log)
    hwnd, _ = wait(f"{was} opens a window", lambda: window(exe))
    wait("it looks for a new version", lambda: asked)
    wait("a click downloads it", lambda: len(asked) > 1, meanwhile=lambda: click(hwnd))
    aside = app / "hon-gui.old.exe"
    if os.environ.get("EXPERIMENT_READ"):
        wait("it takes the old one's place", lambda: exe.exists() and exe.read_bytes() == new.read_bytes(), 15)
    wait("it takes the old one's place", lambda: aside.exists() and exe.exists(), 15)
    assert exe.read_bytes() == new.read_bytes()
    assert hon.poll() is None, "the old version runs until the restart"
    wait("a click ends the old version", lambda: hon.poll() is not None, 60, lambda: click(hwnd))
    assert hon.returncode == 0, hon.returncode
    _, pid = wait("the new version opens a window", lambda: window(exe, hon.pid))
    wait("nothing is left behind", lambda: [f.name for f in app.iterdir()] == ["hon-gui.exe"])
    assert version() == "hon-gui 99.0.0", version()
    assert program(pid) == exe
    print(f"ok: {was} updated itself to {version()}")
    subprocess.run(["taskkill", "/F", "/PID", str(pid)], check=True)
    log.seek(0)
    print(log.read())  # experiment


main(Path(sys.argv[1]), Path(sys.argv[2]))
