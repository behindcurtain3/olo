"""Drive the installed Browser set in a disposable Olo session."""

from contextlib import contextmanager
import os
from pathlib import Path
import runpy
import subprocess
import tempfile
import time

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]


def test_chrome(parser, data):
    root = Path(os.environ["TMPDIR"]).resolve(strict=True)
    try:
        if data:
            directory = data.resolve(strict=True)
            if directory.is_relative_to(root):
                binary = (directory / "olo/chrome/current/chrome").resolve(strict=True)
                if binary.is_relative_to(root) and binary.is_file():
                    return binary
    except OSError:
        pass
    parser.error("Use a private Chrome directory and executable under TMPDIR")


def until(condition, seconds=10):
    deadline = time.monotonic() + seconds
    while True:
        if result := condition():
            return result
        if time.monotonic() >= deadline:
            raise TimeoutError("Browser did not reach the expected state")
        time.sleep(.08)


class Desktop:
    def __init__(self, name):
        self.name = name
        self.measure = runpy.run_path(HERE / "measure")
        self.ts = self.measure["TS"]
        self.directory = Path(self.ts["sdir"](name))

    def command(self, action, *args):
        subprocess.run(["/usr/bin/python3", ROOT / "tools/dev/tsession", action, self.name, *map(str, args)],
                       check=True, timeout=75)

    def ipc(self, request, **fields):
        return self.ts["ipc"](self.name, dict(type=request, **fields))

    def windows(self):
        return [w for w in self.ipc("list_windows")["windows"] if w["app_id"] == "olo.browser"]

    @staticmethod
    def mapped(window):
        # The first control tree can arrive before Wayland has a surface
        # to receive a click. The compositor reports this as settling.
        if window and not window.get("settling") and window["content"]["width"] and window["content"]["height"]:
            return window
        return None

    def window(self):
        return next((w for w in self.windows() if w["focused"]), None)

    def launch(self, *urls, env=None):
        assignments = [f"{k}={v}" for k, v in (env or {}).items()]
        # A rebuild can replace target/debug while a long check is running.
        # Use the UI that was signed with the engine under test.
        root = (env or {}).get("OLO_BROWSER_ENGINE") or os.environ["OLO_BROWSER_ENGINE"]
        binary = Path(root).resolve(strict=True) / "bin/olo-browser"
        self.command("run", *assignments, binary, *urls)
        return until(lambda: self.mapped(self.window()), 45)

    def navigate(self, url):
        self.key(125, 38)
        # Keep each down/up pair in one compositor message. A busy
        # test host can otherwise hold a digit past key repeat.
        self.type_ascii(url + "\n")

    def wait_title(self, text, timeout=25):
        try:
            return until(lambda: (self.window() or {}).get("title", "").startswith(text + " ·"), timeout)
        except TimeoutError:
            actual = (self.window() or {}).get("title")
            raise TimeoutError(f"Expected {text!r} in the active window, found {actual!r}") from None

    def ask(self, **fields):
        return self.measure["ask"](self.measure["browser"](self.name), fields)

    def nodes(self):
        title = self.window()["title"]
        windows = self.ask(tree=True)
        visible = [w for w in windows if w.get("title") == title]
        if len(visible) == 1:
            return visible[0]["nodes"]
        if len(windows) == 1:
            return windows[0]["nodes"]
        raise RuntimeError("A control needs a unique window")

    def control(self, name):
        return next((n for n in self.nodes() if n.get("name") == name and n.get("clickable")
                     and n.get("enabled") and n["width"] > 0 and n["height"] > 0), None)

    def button(self, name):
        node = until(lambda: self.control(name))
        self.point(round(node["x"] + node["width"] / 2), round(node["y"] + node["height"] / 2))

    def tabs(self):
        return [node for window in self.ask(tree=True) for node in window["nodes"] if node["role"] == "Tab"]

    def synth(self, *events):
        self.ts["synth"](self.name, list(events))

    def key(self, *codes):
        self.ts["press"](self.name, codes)

    def next_tab(self):
        # Send Ctrl+Tab and its release together. A pause between two
        # requests can hold Tab through key repeat and skip a document.
        self.synth(dict(type="key", key=29, pressed=True),
                   dict(type="key", key=15, pressed=True),
                   dict(type="key", key=15, pressed=False),
                   dict(type="key", key=29, pressed=False))

    def type_ascii(self, text):
        """Send a burst of US keystrokes through the test compositor."""
        keys, shifted = self.ts["KEYS"], self.ts["SHIFTED"]
        events = []
        for char in text:
            if char in shifted:
                codes = (42, keys[shifted[char]])
            elif "A" <= char <= "Z":
                codes = (42, keys[char.lower()])
            else:
                codes = (keys[char],)
            events.extend(dict(type="key", key=c, pressed=True) for c in codes)
            events.extend(dict(type="key", key=c, pressed=False) for c in reversed(codes))
        self.synth(*events)

    def click(self, x, y, right=False):
        button = 0x111 if right else 0x110
        self.ts["move"](self.name, x, y)
        self.synth(dict(type="button", button=button, pressed=True),
                   dict(type="button", button=button, pressed=False))

    def point(self, x, y):
        content = self.window()["content"]
        self.click(content["x"] + x, content["y"] + y)

    def wait_picture(self, path, visible, *, find=None):
        """Check a 1x window when an image or protected panel has no tree."""
        from contextlib import redirect_stdout
        from io import StringIO
        from PIL import Image

        def painted():
            window = self.mapped((find or self.window)())
            if not window:
                return False
            with redirect_stdout(StringIO()):
                self.shot(path, window=window)
            with Image.open(path) as frame:
                content, border = window["content"], window["frame"]
                x = content["x"] - border["x"] + 6
                y = content["y"] - border["y"] + 6
                return visible(frame.crop((x, y, x + content["width"], y + content["height"])))

        return until(painted)

    def wait_prompt(self, path, button_y=425, *, previous=None):
        """Wait for the enabled button on this test display. A protected prompt has no tree."""
        until(lambda: not self.ask(tree=True))
        assert not self.ask(review=True)

        def enabled(frame):
            x, y = 692, button_y
            button = frame.crop((x - 13, y - 7, x + 45, y + 7)).convert("L")
            light = frame.getpixel((x + 70, y))
            if min(light[:3]) > 180 and sum(button.histogram()[:80]) > 12:
                # Get Code and Fill Code occupy the same button. Wait for
                # the new label before approving the second action.
                label = button.point(lambda shade: 255 if shade < 80 else 0).tobytes()
                if label != previous:
                    return label

        label = self.wait_picture(path, enabled)
        assert not self.ask(tree=True)
        return label

    def wait_appearance(self, theme, scale, app="olo.browser", protected=False):
        """Wait for the selected theme and scale to reach the front window."""
        def appearance():
            window = next((w for w in self.ipc("list_windows")["windows"]
                           if w["app_id"] == app and w["focused"]), None)
            if not self.mapped(window):
                return None
            # A protected window acknowledges its drawing but omits its review.
            if protected:
                return window
            reviews = self.measure["ask"](window["pid"], {"review": True})
            if any(r.get("surface") == window["surface"] and not r.get("resizing")
                   and r["scale"] == scale and r["dark"] == (theme != "light") for r in reviews):
                return window

        return self.drawn(until(appearance))

    def drawn(self, window=None):
        """Wait for app_server to receive the kit window's latest drawing."""
        window = window or until(lambda: self.mapped(self.window()))
        until(lambda: self.measure["ask"](window["pid"], {"window_picture": window["surface"]}).get("ready"))
        return window

    def still(self, path, *, window=None):
        self.shot(path, window=self.drawn(window))

    def shot(self, path, *, window=None):
        frame = (window or self.window())["frame"]
        bounds = (frame["x"] - 6, frame["y"] - 6, frame["width"] + 12, frame["height"] + 12)
        self.ts["shot"](self.name, str(path), bounds)

    def sample(self, pid):
        tree = self.measure["sample"](pid)
        if pid not in tree:
            raise RuntimeError("Browser quit during sampling")
        total = self.measure["total"]
        return dict(pss_kib=total(tree, "pss"), rss_kib=total(tree, "rss"), fds=total(tree, "fds"),
                    processes=len(tree), tree=tree)


@contextmanager
def private(size="1280x800", *flags):
    saved = os.environ.copy()
    try:
        with tempfile.TemporaryDirectory(prefix="bt", dir=saved["TMPDIR"]) as root:
            for key in ("WAYLAND_DISPLAY", "OLO_SOCKET", "OLO_SESSION", "OLO_SESSION_PID"):
                os.environ.pop(key, None)
            os.environ.update(TSESSION_DIR=root, TSESSION_TREE_ONLY="1", TSESSION_OWNER="none")
            desk = Desktop("br")
            desk.command("start", size, "--light", *flags, *([] if "--scale" in flags else ["--scale", "1"]))
            try:
                yield desk
            finally:
                desk.command("stop")
    finally:
        os.environ.clear()
        os.environ.update(saved)
