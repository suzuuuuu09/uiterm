"""macOS GUI input and idle process measurements for the isolated probe."""

import ctypes as ct
import json
from pathlib import Path
import runpy
from shlex import quote
import statistics
import subprocess
import sys
import time

bench = runpy.run_path(str(Path(__file__).resolve().parents[2] / "scripts/bench-app.py"))


def sender():
    cg = ct.CDLL("/System/Library/Frameworks/CoreGraphics.framework/CoreGraphics")
    cf = ct.CDLL("/System/Library/Frameworks/CoreFoundation.framework/CoreFoundation")
    cg.CGPreflightPostEventAccess.restype = ct.c_bool
    if not cg.CGPreflightPostEventAccess():
        raise RuntimeError("macOSのアクセシビリティ権限が必要です")
    cg.CGEventCreateKeyboardEvent.argtypes = [ct.c_void_p, ct.c_uint16, ct.c_bool]
    cg.CGEventCreateKeyboardEvent.restype = ct.c_void_p
    cg.CGEventSetFlags.argtypes = [ct.c_void_p, ct.c_uint64]
    cg.CGEventPostToPid.argtypes = [ct.c_int, ct.c_void_p]
    cf.CFRelease.argtypes = [ct.c_void_p]

    def send(pid, keycode, flags=0):
        for down in (True, False):
            event = cg.CGEventCreateKeyboardEvent(None, keycode, down)
            if not event:
                raise RuntimeError("キーイベントを作成できません")
            try:
                cg.CGEventSetFlags(event, flags)
                cg.CGEventPostToPid(pid, event)
            finally:
                cf.CFRelease(event)

    return send


def sample(roots, core):
    rows = bench["processes"]()
    ids = bench["process_ids"](rows, {*roots, *bench["socket_roots"](core)})
    output = subprocess.check_output(
        ["/bin/ps", "-p", ",".join(map(str, sorted(ids))), "-o", "pid=,time="], text=True,
    )
    cpu = {}
    for line in output.splitlines():
        pid, duration = line.split()
        seconds = 0.0
        for part in duration.split(":"):
            seconds = seconds * 60 + float(part)
        cpu[int(pid)] = seconds
    return ids, cpu, sum(rows[pid]["rss_kib"] for pid in ids)


def idle(roots, socket):
    for _ in range(3):
        before_ids, before_cpu, before_rss = sample(roots, socket)
        started = time.monotonic()
        time.sleep(5)
        after_ids, after_cpu, after_rss = sample(roots, socket)
        if before_ids == after_ids == before_cpu.keys() == after_cpu.keys():
            break
    else:
        raise RuntimeError("アイドル計測中にプロセス構成が変わりました")
    return {
        "processes": len(after_ids),
        "rss_mib_average": round((before_rss + after_rss) / 2048, 2),
        "cpu_percent": round(100 * (sum(after_cpu.values()) - sum(before_cpu.values()))
                             / (time.monotonic() - started), 2),
    }


def measure(lab, uiterm, pane, server_pid, wait_for, finish):
    send = sender()
    visible = bench["window_detector"]()
    marker = lab.root / "input-time"
    ready = lab.root / "input-ready"
    grid = lab.root / "input-grid"
    responder = lab.root / "responder.py"
    responder.write_text(
        "from pathlib import Path\nimport os, termios, time, tty\n"
        "previous = termios.tcgetattr(0)\ntty.setraw(0)\n"
        "try:\n"
        "    Path('input-ready').touch()\n"
        "    for _ in range(24):\n"
        "        if os.read(0, 1) != b'a':\n"
        "            raise RuntimeError('計測用の a キーを受信できませんでした')\n"
        "        Path('input-time').write_text(str(time.monotonic_ns()))\n"
        "        Path('input-grid').write_text(str(os.get_terminal_size()))\n"
        "finally:\n"
        "    termios.tcsetattr(0, termios.TCSADRAIN, previous)\n"
    )
    python = str(Path(sys.executable).resolve())
    for name in ("baseline", "herdr-attach", "herdr-attach", "baseline"):
        marker.unlink(missing_ok=True)
        ready.unlink(missing_ok=True)
        attached = name == "herdr-attach"
        if attached:
            command = f"{quote(python)} responder.py"
            lab.rpc("pane.send_input", pane_id=pane["pane_id"], text=command, keys=["enter"])
            argv = (lab.herdr, "terminal", "attach", pane["terminal_id"])
        else:
            argv = (python, str(responder))
        baseline_sockets = bench["private_core_sockets"]()
        app = lab.gui(uiterm, *argv)
        try:
            wait_for(lambda: visible(app.pid))
            wait_for(ready.is_file)
            def app_core():
                rows = bench["processes"]()
                children = bench["process_ids"](rows, [app.pid])
                candidates = bench["private_core_sockets"]() - baseline_sockets
                return next((path for path in candidates if children & bench["socket_roots"](path)), None)

            core = wait_for(app_core)
            time.sleep(1)
            roots = [app.pid, *([server_pid] if attached else [])]
            stats = idle(roots, core)
            latencies = []
            for _ in range(24):
                marker.unlink(missing_ok=True)
                start = time.monotonic_ns()
                send(app.pid, 0)  # ANSI A key
                def received():
                    try:
                        return int(marker.read_text())
                    except (FileNotFoundError, ValueError):
                        return None
                latencies.append(round((wait_for(received, 2) - start) / 1e6, 3))
                time.sleep(0.02)
            stats.update(
                condition=name, grid=grid.read_text(), samples_ms=latencies,
                p50_ms=statistics.median(latencies), p95_ms=sorted(latencies)[22],
            )
            print(json.dumps(stats), flush=True)
        finally:
            finish(app)
