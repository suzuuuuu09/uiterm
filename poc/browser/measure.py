#!/usr/bin/env python3
"""Measure the isolated GPUI browser PoC in a logged-in macOS GUI session."""

import argparse
import ctypes as c
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import re
import runpy
import subprocess
import sys
import tempfile
import threading
import time
import tty


HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]


class Page(BaseHTTPRequestHandler):
    def do_GET(self):
        body = (HERE / "page.html").read_bytes()
        self.send_response(200)
        self.send_header("Content-Type", "text/html; charset=utf-8")
        self.send_header("Content-Security-Policy", "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; base-uri 'none'; form-action 'none'")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *_):
        pass


def pty_probe(path):
    tty.setraw(0)
    with open(path, "w", buffering=1) as received:
        received.write(f"{time.monotonic_ns()}\n")
        while True:
            data = os.read(0, 4096)
            if not data:
                break
            stamp = time.monotonic_ns()
            grid = os.get_terminal_size(0)
            received.write(f"{stamp} {len(data)} {grid.columns} {grid.lines}\n")
            os.write(1, b".")


def wait(check, label, seconds=15):
    stop = time.monotonic() + seconds
    while time.monotonic() < stop:
        result = check()
        if result:
            return result
        time.sleep(0.01)
    raise RuntimeError(f"timed out: {label}")


class Events:
    def __init__(self):
        self.cg = c.CDLL("/System/Library/Frameworks/CoreGraphics.framework/CoreGraphics")
        self.cg.CGPreflightPostEventAccess.argtypes = []
        self.cg.CGPreflightPostEventAccess.restype = c.c_bool
        if not self.cg.CGPreflightPostEventAccess():
            raise SystemExit("実行元のアプリにmacOSのアクセシビリティ権限を許可してください")
        cf = c.CDLL("/System/Library/Frameworks/CoreFoundation.framework/CoreFoundation")
        self.release = cf.CFRelease
        self.release.argtypes = [c.c_void_p]
        self.cg.CGEventCreateKeyboardEvent.argtypes = [c.c_void_p, c.c_uint16, c.c_bool]
        self.cg.CGEventCreateKeyboardEvent.restype = c.c_void_p
        self.cg.CGEventPostToPid.argtypes = [c.c_int, c.c_void_p]
        self.cg.CGEventSetFlags.argtypes = [c.c_void_p, c.c_uint64]

    def post(self, pid, event, flags=0):
        if not event:
            raise RuntimeError("CGEvent creation failed")
        self.cg.CGEventSetFlags(event, flags)
        self.cg.CGEventPostToPid(pid, event)
        self.release(event)

    def key(self, pid, code, flags=0):
        for down in (True, False):
            self.post(pid, self.cg.CGEventCreateKeyboardEvent(None, code, down), flags)


def geometry(pid):
    output = subprocess.check_output(["osascript", "-e", f'''
tell application "System Events"
    tell first application process whose unix id is {pid}
        set {{x, y}} to position of window 1
        set {{w, h}} to size of window 1
        return {{x, y, w, h}}
    end tell
end tell
'''], text=True, timeout=10)
    return tuple(map(int, output.strip().split(", ")))


def resources(bench, pid, socket, before, observed, *, after_close=False):
    rows = bench["processes"]()
    roots = bench["socket_roots"](socket)
    if not after_close:
        roots.add(pid)
    tree = bench["process_ids"](rows, roots)
    xpc = {pid for pid, _, _ in bench["identities"](rows, webkit(rows)) - before}
    pids = tree | xpc
    if after_close:
        survivors = {pid for pid, _, _ in bench["identities"](rows, rows.keys()) & observed}
        pids.update(bench["process_ids"](rows, survivors))
    else:
        observed.update(bench["identities"](rows, pids))

    return {
        str(p): {
            "role": rows[p]["binary"].rsplit("/", 1)[-1],
            "ppid": rows[p]["ppid"],
            "rss_kib": rows[p]["rss_kib"],
            "cpu_percent": rows[p]["cpu_percent"],
            "xpc_delta": p in xpc and p not in tree,
        }
        for p in sorted(pids)
    }


def webkit(rows):
    return {
        p for p, info in rows.items()
        if re.search(r"/com\.apple\.WebKit\.(Networking|WebContent|GPU)(?:\.Development)?$", info["binary"])
    }


def trial(binary, mode, url, bench, shutdown, events):
    with tempfile.TemporaryDirectory(prefix="uiterm-web-", dir="/tmp") as directory:
        root = Path(directory)
        env = os.environ.copy()
        for name in ("HOME", "XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_CACHE_HOME",
                     "XDG_RUNTIME_DIR", "TMPDIR"):
            path = root / name
            path.mkdir(mode=0o700)
            env[name] = str(path)
        env.pop("UITERM_BROWSER_POC_URL", None)
        if mode == "lifecycle":
            env["UITERM_BROWSER_POC_URL"] = url

        initial_rows = bench["processes"]()
        before = bench["identities"](initial_rows, webkit(initial_rows))
        socket_before = bench["private_core_sockets"]()
        received = root / "received"
        app_log = root / "app"
        visible = bench["window_detector"]()
        with app_log.open("w") as log:
            start = time.monotonic_ns()
            app = subprocess.Popen(
                [str(binary), "--minimal", "--cols", "110", "--rows", "24",
                 "--font-preset", "menlo", "--cursor-blink", "off",
                 "--cmd", sys.executable, str(HERE / "measure.py"), "--pty", str(received)],
                env=env, stdout=log, stderr=log,
            )
            try:
                wait(lambda: visible(app.pid), "window")
                window_ms = (time.monotonic_ns() - start) / 1e6
                wait(lambda: received.exists() and received.stat().st_size, "PTY ready")
                pty_ms = (int(received.read_text().splitlines()[0]) - start) / 1e6
                sockets = bench["private_core_sockets"]() - socket_before
                if len(sockets) > 1:
                    raise RuntimeError("concurrent uiterm startup during measurement")
                socket = next(iter(sockets), None)
                _, _, width, height = geometry(app.pid)

                def shortcut(index):
                    # ANSI virtual keycodes for 1–5 with Control and Option.
                    events.key(app.pid, (18, 19, 20, 21, 23)[index - 1], (1 << 18) | (1 << 19))

                observed = set()

                def stage(name):
                    time.sleep(0.8)
                    samples = []
                    for _ in range(3):
                        samples.append(resources(bench, app.pid, socket, before, observed))
                        time.sleep(0.4)
                    latency = []
                    count = len(received.read_text().splitlines())
                    grids = set()
                    for _ in range(20):
                        sent = time.monotonic_ns()
                        events.key(app.pid, 0)
                        count += 1
                        lines = wait(lambda: read_count(received, count), "key reached PTY")
                        stamp, length, cols, rows = map(int, lines[-1].split())
                        grids.add((cols, rows))
                        if length != 1 or len(lines) != count or stamp < sent:
                            raise RuntimeError("unexpected PTY data")
                        latency.append((stamp - sent) / 1e6)
                        time.sleep(0.02)
                    return {"stage": name, "processes": samples, "key_to_pty_ms": latency,
                            "terminal_grids": sorted(grids)}

                def show():
                    n = app_log.read_text().count("load finished")
                    stamp = time.monotonic_ns()
                    shortcut(1)
                    wait(lambda: app_log.read_text().count("load finished") > n, "page load")
                    return (time.monotonic_ns() - stamp) / 1e6

                stages = [stage("uncreated" if mode == "lifecycle" else mode)]
                load_ms = []
                if mode == "lifecycle":
                    for cycle in range(3):
                        load_ms.append(show())
                        if cycle == 0:
                            count = len(received.read_text().splitlines())
                            shortcut(5)
                            time.sleep(0.15)
                            for code in (48, 48, 48, 0, 11, 8):
                                events.key(app.pid, code)
                                time.sleep(0.04)
                            events.key(app.pid, 0, 1 << 20)
                            time.sleep(0.15)
                            if read_count(received, count + 1):
                                raise RuntimeError("browser keys reached the PTY")
                            shortcut(4)
                            stages.append(stage("shown"))
                            shortcut(2)
                            stages.append(stage("hidden"))
                        shortcut(3)
                        stages.append(stage(f"destroyed-{cycle + 1}"))

                shutdown["close_window"](app.pid)
                if app.wait(timeout=10) != 0:
                    raise RuntimeError("unexpected app exit status")
                time.sleep(2)
                after = resources(bench, app.pid, socket, before, observed, after_close=True)
                return {
                    "mode": mode, "window_ms": window_ms, "pty_ms": pty_ms,
                    "window_size_points": [width, height],
                    "show_to_load_ms": load_ms, "stages": stages, "after_close": after,
                    "app_measurements": [
                        line for line in app_log.read_text().splitlines()
                        if line.startswith("browser-poc:")
                    ],
                }
            except Exception:
                print(app_log.read_text(), file=sys.stderr)
                raise
            finally:
                if app.poll() is None:
                    app.terminate()
                    app.wait(timeout=15)


def read_count(path, count):
    lines = path.read_text().splitlines()
    return lines if len(lines) >= count else None


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--pty", type=Path)
    parser.add_argument("--serve", type=int, metavar="PORT")
    parser.add_argument("--baseline", type=Path)
    parser.add_argument("--poc", type=Path)
    parser.add_argument("--repeats", type=int, default=3)
    args = parser.parse_args()
    if args.pty:
        pty_probe(args.pty)
        return
    if args.serve:
        with ThreadingHTTPServer(("127.0.0.1", args.serve), Page) as server:
            server.serve_forever()
        return
    if sys.platform != "darwin" or not args.baseline or not args.poc or args.repeats < 1:
        parser.error("macOS benchmark requires --baseline and --poc and a positive --repeats")

    bench = runpy.run_path(str(ROOT / "scripts" / "bench-app.py"))
    shutdown = runpy.run_path(str(ROOT / "scripts" / "test-macos-shutdown.py"))
    events = Events()
    with ThreadingHTTPServer(("127.0.0.1", 0), Page) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        url = f"http://127.0.0.1:{server.server_port}/first"
        for repeat in range(args.repeats):
            for binary, mode in [(args.baseline, "baseline"), (args.poc, "disabled"),
                                 (args.poc, "lifecycle")]:
                result = trial(binary.resolve(), mode, url, bench, shutdown, events)
                result["repeat"] = repeat + 1
                print(json.dumps(result, ensure_ascii=False), flush=True)
        server.shutdown()


if __name__ == "__main__":
    main()
