"""Serve the local journeys in a disposable Browser or Chrome window."""

from contextlib import ExitStack
from email.parser import BytesParser
from email.policy import default
import gzip
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import re
import runpy
import select
import threading
from urllib.parse import parse_qs, urlsplit

HERE = Path(__file__).resolve().parent
FIXTURES = HERE / "fixtures/journeys"
desktop = runpy.run_path(HERE / "desktop.py")
DRIVERS = "mail chat editor order route network offline drawing language meeting".split()
TYPING = {
    "mail-reply": "The ridge is open.",
    "chat-send": "Wind from the west",
    "edit-type": "The evening sky",
    "edit-undo": (29, 44),
    "edit-redo": (29, 42, 44),
    "edit-range": "north",
    "edit-shadow": "Observations",
}


class Station(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def send(self, body=b"", kind="text/plain", status=200, **headers):
        if isinstance(body, str):
            body = body.encode()
        self.send_response(status)
        self.send_header("Content-Type", kind)
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Cache-Control", "no-store")
        for key, value in headers.items():
            self.send_header(key.replace("_", "-"), value)
        self.end_headers()
        if body:
            try:
                self.wfile.write(body)
            except (ConnectionResetError, BrokenPipeError):
                pass

    def info(self, data, **headers):
        self.send(json.dumps(data, ensure_ascii=False), "application/json", **headers)

    def do_GET(self):
        self.dispatch(b"")

    def do_POST(self):
        length = int(self.headers.get("Content-Length", 0))
        if length < 0 or length > 1024 * 1024:
            return self.send(status=413)
        self.dispatch(self.rfile.read(length))

    def dispatch(self, body):
        target = urlsplit(self.path)
        path = target.path
        state = self.server.state
        driver = state["driver"]
        if path == "/":
            return self.send(f"""<!doctype html><html lang="en"><meta charset="utf-8">
<meta name="station" content="{state["other"]}">
<title>Field log · {driver.capitalize()}</title>
<link rel="stylesheet" href="/station.css"><link rel="icon" href="data:,">
<header><strong>RIDGE OBSERVATORY</strong><output></output></header>
<main></main><script src="/shared.js"></script><script src="/{driver}.js"></script></html>""", "text/html")
        if path in {"/shared.js", f"/{driver}.js", "/station.css"}:
            kind = "text/css" if path.endswith("css") else "text/javascript"
            return self.send((FIXTURES / path[1:]).read_bytes(), kind + "; charset=utf-8")
        if path == "/favicon.ico":
            return self.send(status=204)
        if path in ("/input", "/result", "/done"):
            if self.command != "POST" or self.headers.get_content_type() != "application/json":
                return self.send(status=400)
            value = json.loads(body)
            if path == "/input":
                action = value["action"]
                if action not in TYPING or ("edit-undo" if action == "edit-redo" else action) not in state["cases"]:
                    return self.send(status=400)
                state["type"](TYPING[action])
            with state["progress"]:
                if path == "/result":
                    key = value["id"]
                    if key not in state["cases"] or key in state["results"]:
                        state["error"] = "Unexpected or repeated result " + key
                    else:
                        state["results"][key] = value["error"]
                        print(key, value["error"] or "pass", flush=True)
                if path == "/done":
                    state["closed"] = True
                    state["error"] = state["error"] or value.get("error")
                state["progress"].notify_all()
            return self.info(True)
        if path == "/inbox.js":
            return self.send('onmessage = async () => postMessage(await (await fetch("/mail")).json())',
                             "text/javascript")
        if path == "/mail":
            if body:
                state["mail"].update(json.loads(body))
            return self.info(state["mail"] if state["mail"]["open"] else {"open": False})
        if path == "/channel":
            room = state.setdefault("room", {"posts": [], "reactions": 0})
            if body:
                message = json.loads(body)
                if "revision" in message:
                    room["posts"][message["id"]].update(message)
                elif "text" in message:
                    room["posts"].append(dict(message, id=len(room["posts"])))
                elif "reaction" in message:
                    room["reactions"] += 1
            return self.info(room)
        if path == "/stream":
            first = int(parse_qs(target.query).get("start", [0])[0])
            lines = ["Sunset at 18:20", "Windy tonight", "Clouds clearing", "Open the dome", "Dome open", "All clear"]
            content = "".join(f"{i + 1} {s}\n" for i, s in enumerate(lines[first:first+2], start=first)).encode()
            self.protocol_version = "HTTP/1.1"
            self.send_response(200)
            self.send_header("Connection", "close")
            self.send_header("Content-Type", "text/plain")
            self.send_header("Transfer-Encoding", "chunked")
            self.end_headers()
            for part in (content[:5], content[5:21], content[21:]):
                if part:
                    self.wfile.write(f"{len(part):x}\r\n".encode() + part + b"\r\n")
            self.wfile.write(b"0\r\n\r\n")
            return
        if path == "/ridge.svg":
            return self.send("""<svg xmlns="http://www.w3.org/2000/svg" width="156" height="64">
<rect width="156" height="64" fill="#364e68"/><circle cx="118" cy="20" r="12" fill="#fbd47d"/>
<path d="M0 51L61 6L116 56L147 32L160 64H0Z" fill="#a8c8bc"/></svg>""", "image/svg+xml")
        if path == "/order":
            orders = state.setdefault("orders", [])
            if body:
                item = json.loads(body)
                if item.get("cancel"):
                    orders[0]["balance"] = 0
                elif item.get("payment") == "simulation" and item["amount"] == 4050:
                    orders.append({"number": len(orders) + 21, "balance": item["amount"]})
                else:
                    return self.send(status=400)
            return self.info(orders)
        if path == "/discount":
            return self.info(450 if json.loads(body)["code"] == "RIDGE" else 0)
        if path == "/quote":
            return self.info({"US": 650, "CA": 825}[json.loads(body)["country"]])
        if path == "/note":
            if body:
                state.setdefault("edits", []).append(json.loads(body))
            return self.info(state.get("edits", []))
        if path == "/unavailable":
            return self.send(status=503)
        if path == "/chapter/start":
            return self.send('<base href="/guide/south/"><a href="../sky">Sky</a>', "text/html")
        if path == "/chapter/first":
            return self.send(status=302, Location="second")
        if path == "/chapter/second":
            return self.send(status=301, Location="../guide/sky")
        if path == "/guide/sky":
            return self.send("<title>Sky map</title><h1>Spring sky</h1>", "text/html")
        if path in ("/post", "/replay"):
            return self.send(status=303 if path == "/post" else 307, Location="/receipt")
        if path == "/receipt":
            return self.info([self.command, body.decode()])
        if path == "/satellite":
            return self.send("""<title>West</title><script>
parent.postMessage([location.origin, document.title], "*");</script>""", "text/html")
        if path == "/read":
            state["reads"] = state.get("reads", 0) + 1
            return self.info({"edition": self.headers.get("X-Edition"), "number": state["reads"]})
        if path == "/zipped":
            return self.send(gzip.compress("Mañana".encode()), Content_Encoding="gzip")
        if path == "/range":
            match = re.fullmatch(r"bytes=(\d+)-(\d+)", self.headers.get("Range", ""))
            book = b"0123456789abcdef"
            if not match:
                return self.send(book)
            lo, hi = map(int, match.groups())
            return self.send(book[lo:hi+1], status=206, Content_Range=f"bytes {lo}-{hi}/{len(book)}")
        if path == "/form":
            content_type = self.headers["Content-Type"].encode()
            parts = BytesParser(policy=default).parsebytes(b"Content-Type: " + content_type + b"\r\n\r\n" + body)
            return self.info([[p.get_param("name", header="Content-Disposition"), p.get_filename(),
                               list(p.get_payload(decode=True))] for p in parts.iter_parts()])
        if path == "/hold":
            self.send_response(200)
            self.send_header("Content-Length", "4")
            self.end_headers()
            self.wfile.write(b"L")
            state["hold"].wait(60)
            return
        if path == "/catalog":
            return self.send("<title>Crème brûlée</title>".encode("cp1252"), "text/html; charset=windows-1252")
        if path == "/station":
            return self.info("Southeast", Access_Control_Allow_Origin=state["origin"],
                             Access_Control_Expose_Headers="X-Station", X_Station="Signal Hill")
        if path == "/mean.js":
            return self.send("onmessage = e => postMessage(e.data.reduce((n, v) => n + v, 0) / e.data.length)",
                             "text/javascript")
        if path == "/sums/total.js":
            return self.send("import { cost } from './price.js'; export const total = cost * 4;", "text/javascript")
        if path == "/sums/price.js":
            return self.send("export const cost = 15;", "text/javascript")
        if path == "/blank":
            return self.send("<title>Observation log</title>", "text/html")
        self.send(status=404)


def exercise(driver, cases, dest, chrome_data=None):
    if driver not in DRIVERS:
        raise ValueError(driver)
    with ExitStack() as stack:
        desk = stack.enter_context(desktop["private"]("1600x1000"))
        app = "google-chrome" if chrome_data else "olo.browser"

        def foreground():
            return next((w for w in desk.ipc("list_windows")["windows"]
                         if w["focused"] and w["app_id"] == app), None)

        def type_text(text):
            def ready():
                window = foreground()
                return window and window["title"].startswith("Field log") and window.get("content", {}).get("width", 0) > 0

            desktop["until"](ready, 30)
            if isinstance(text, tuple):
                desk.key(29 if chrome_data else 125, *text[1:])
            else:
                desk.type_ascii(text)

        state = {
            "driver": driver, "cases": set(cases), "type": type_text, "progress": threading.Condition(),
            "results": {}, "error": None, "closed": False, "hold": threading.Event(),
            "mail": {"open": True, "folder": "Inbox", "flag": False, "messages": [
                {"sender": "Renée", "subject": "Weather report", "text": "Snow overnight. Can we open the ridge?",
                 "unread": True}, {"sender": "Jan", "subject": "Duty roster", "text": "See you on Sunday."}
            ]},
        }
        for name, host in [("origin", "127.0.0.1"), ("other", "127.0.0.2")]:
            server = stack.enter_context(ThreadingHTTPServer((host, 0), Station))
            server.state = state
            state[name] = f"http://{host}:{server.server_port}"
            threading.Thread(target=server.serve_forever, args=(.1,), daemon=True).start()
            stack.callback(server.shutdown)
        stack.callback(state["hold"].set)
        url = state["origin"] + "/"
        if chrome_data:
            desk.command("run", "XDG_DATA_HOME=" + str(chrome_data), "olo-chrome", "--no-first-run",
                         "--no-default-browser-check", "--user-data-dir=" + str(desk.directory / "web-profile"),
                         "--disable-background-networking", url)
        else:
            desk.launch(url)
        window = desktop["until"](foreground, 45)
        progress = state["progress"]
        with progress:
            while not state["closed"] and not state["error"]:
                count = len(state["results"])
                if not progress.wait_for(lambda: state["closed"] or state["error"]
                                         or len(state["results"]) != count, timeout=65):
                    state["error"] = "No further response from the page"
                    break
        if state["error"]:
            print(driver, state["error"], flush=True)
        if set(state["results"]) != set(cases):
            state["error"] = state["error"] or "The page omitted a result"
        if not state["closed"] or any(state["results"].values()):
            desk.ts["shot"](desk.name, str(dest / "failure.png"), None)
        descriptor = os.pidfd_open(window["pid"])
        try:
            if desk.ipc("close", id=window["id"])["type"] != "ok":
                raise RuntimeError("Cannot close the field log")
            if not select.select([descriptor], [], [], 30)[0]:
                raise RuntimeError("Browser remained after closing the field log")
        finally:
            os.close(descriptor)
        return state["results"], state["error"]
