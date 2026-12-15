"""Run Tracker on a private desktop: the desktop's Quit paths, before and
after an upgrade, and after it took the desktop by a forwarded launch."""

import json
import os
from pathlib import Path
import socket
import subprocess
import sys
import time

HANG_GUARD = 75
root = Path(os.environ["TSESSION_DIR"])
home = Path.home()
runtime = root / "run"
desk = root / "desks/q"
tracker = Path(sys.argv[1])
tool = Path(__file__).resolve().parents[3] / "tools/dev/tsession"
log_path = root / "tracker.log"
assert root == Path(os.environ["TMPDIR"])


def session(action, *args):
    subprocess.run([sys.executable, "-I", tool, action, "q", *map(str, args)],
                   check=True, timeout=HANG_GUARD)


def wait(what, read):
    until = time.monotonic() + HANG_GUARD
    while time.monotonic() < until:
        try:
            if result := read():
                return result
        except OSError:
            pass
        time.sleep(0.02)
    raise AssertionError(f"waiting for {what}")


def request(path, **msg):
    assert path.resolve().is_relative_to(root)
    with socket.socket(socket.AF_UNIX) as stream:
        stream.settimeout(HANG_GUARD)
        stream.connect(str(path))
        stream.sendall(json.dumps(msg).encode() + b"\n")
        return json.loads(stream.makefile().readline())


def server(**msg):
    return request(Path(env["OLO_SOCKET"]), **msg)


def windows():
    return [w for w in server(type="list_windows")["windows"] if w.get("pid") == app.pid]


def window(title):
    return next((w for w in windows() if w["title"] == title and w.get("content") and not w.get("settling")), None)


def desktop():
    """The desktop layer surface this Tracker shows (`ListWindows` doesn't
    list layer surfaces)."""
    layers = server(type="layer_clients")["clients"]
    return any(pid == app.pid and namespace == "desktop" for pid, namespace in layers)


def forward(*args):
    path = runtime / f"olo.tracker-{env['WAYLAND_DISPLAY']}.sock"
    wait("Tracker's launch socket", lambda: path.is_socket() and path)
    with socket.socket(socket.AF_UNIX) as stream:
        stream.settimeout(HANG_GUARD)
        stream.connect(str(path))
        stream.sendall(json.dumps({"args": [str(a) for a in args], "cwd": str(home)}).encode() + b"\n")
        replies = stream.makefile()
        assert replies.readline().strip() == "olo-instance 2"
        assert replies.readline().strip() == "ok", args


def wait_log(marker, count):
    def read():
        lines = [l for l in log_path.read_text(errors="replace").splitlines() if marker in l]
        return True if len(lines) >= count else None
    wait(f"{count} log lines: {marker}", read)


def quit_paths(tracker_pid, before):
    # An agent's QuitApp.
    reply = server(type="quit_app", pid=tracker_pid)
    assert reply["type"] == "ok", reply
    wait_log("tracker: asked to quit; the desktop keeps running", before + 1)
    assert app.poll() is None, "the desktop's Tracker ended on QuitApp"
    assert wait("the desktop after QuitApp", desktop)
    # A folder window's Quit (FolderAsk::Quit).
    folder = wait("the Pictures window", lambda: window("Pictures"))
    reply = request(runtime / f"olo-menus-{tracker_pid}.sock",
                    invoke_in={"surface": folder["surface"], "command": "quit"})
    assert reply.get("ok"), reply
    wait_log("tracker: asked to quit; the desktop keeps running", before + 2)
    assert app.poll() is None, "the desktop's Tracker ended on a folder window's Quit"
    assert wait("the desktop after the folder's Quit", desktop)
    # Cmd+Q on the desktop itself (not a window's menu): the desktop stays
    # and so does its folder window.
    folder = wait("the Pictures window", lambda: window("Pictures"))
    frame = folder.get("frame")
    points = [(5, 5), (1275, 5), (5, 795), (1275, 795), (640, 795), (5, 400), (1275, 400)]
    if frame:
        left, top = frame["x"], frame["y"]
        right, bottom = left + frame["width"], top + frame["height"]
        points = [(x, y) for x, y in points if not (left <= x <= right and top <= y <= bottom)]
    assert points, "no exposed desktop to click"
    session("click", *points[0])
    wait("the desktop focused", lambda: all(not w["focused"] for w in windows()))
    session("key", 125, 16)
    wait_log("tracker: asked to quit; the desktop keeps running", before + 3)
    assert app.poll() is None, "the desktop's Tracker ended on Cmd+Q while the desktop showed"
    assert wait("the desktop after Cmd+Q", desktop)
    assert wait("the Pictures window after Cmd+Q", lambda: window("Pictures"))


def stop_session(main_failed):
    """Stop the private session; a failure is re-raised when the test
    itself passed, and only logged when it would mask a test failure."""
    try:
        session("stop")
    except Exception as e:
        if not main_failed:
            raise
        print(f"session stop failed: {e}", file=sys.stderr)


def main():
    global app, env
    home.mkdir(parents=True)
    (home / "Desktop").mkdir()
    (home / "Pictures").mkdir()
    (home / "Documents").mkdir()
    log = open(log_path, "wb", buffering=0)
    app = None
    main_failed = False
    try:
        session("start", "1280x800", "--scale", 1, "--owner", os.getpid(), "--home", home, "--session", "--no-shell")
        info = json.loads((desk / "env.json").read_text())
        env = dict(os.environ, **{k: v for k, v in info.items() if isinstance(v, str)})
        # D-Bus's file manager first: no desktop and no window of its own.
        app = subprocess.Popen([tracker, "--file-manager"], env=env, stdout=subprocess.DEVNULL, stderr=log)
        wait("the file manager listed", lambda: any(a["pid"] == app.pid for a in server(type="list_apps")["apps"]))
        # The desktop role arrives by a forwarded launch (the session's
        # Tracker would send it this way), not in this process's arguments.
        forward("--desktop")
        wait("the desktop window", desktop)
        # An empty desktop selection: two empty folder windows and nothing chosen.
        forward(home / "Pictures")
        wait("the Pictures window", lambda: window("Pictures"))
        forward(home / "Documents")
        wait("the Documents window", lambda: window("Documents"))
        quit_paths(app.pid, 0)
        # An in-place upgrade: app_server restarts, Tracker re-executes with
        # its original arguments (--file-manager) and the saved role.
        session("reload")
        wait_log("re-executing", 1)
        wait("the desktop window after the upgrade", desktop)
        wait("the Pictures window after the upgrade", lambda: window("Pictures"))
        wait("the Documents window after the upgrade", lambda: window("Documents"))
        wait("Tracker listed again after the upgrade", lambda: any(a["pid"] == app.pid for a in server(type="list_apps")["apps"]))
        quit_paths(app.pid, 3)
        # Close All (Deskbar's team command sends Close for each window of the
        # team) closes both folder windows, and the desktop stays.
        folders = [wait(name, lambda name=name: window(name)) for name in ("Pictures", "Documents")]
        assert len(folders) == 2
        for folder in folders:
            server(type="close", id=folder["id"])
        wait("both folder windows closed", lambda: all(not window(name) for name in ("Pictures", "Documents")))
        assert app.poll() is None, "Close All ended the desktop's Tracker"
        assert wait("the desktop after Close All", desktop)
    except BaseException:
        main_failed = True
        raise
    finally:
        if app is not None and app.poll() is None:
            app.kill()
            try:
                app.wait(timeout=HANG_GUARD)
            except subprocess.TimeoutExpired:
                pass
        log.close()
        stop_session(main_failed)


if __name__ == "__main__":
    main()
