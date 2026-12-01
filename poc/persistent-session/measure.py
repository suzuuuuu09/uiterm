#!/usr/bin/env python3
"""Compare the temporary and persistent configurations on macOS."""

import argparse
import json
from pathlib import Path
import runpy
import statistics
import sys
import tempfile
import time

from probe import BENCH, QUIT, Profile, marker, wait_for, wait_for_key

MAC = runpy.run_path(str(Path(__file__).resolve().parents[1] / "herdr-session-sharing/macos.py"))

RESPONDER = """
import os
from pathlib import Path
import sys
import time
import tty

tty.setraw(0)
root = Path(sys.argv[1])
(root / 'ready').touch()
while os.read(0, 1) == b'a':
    temporary = root / 'next'
    temporary.write_text(str(time.monotonic_ns()) + ' ' + str(tuple(os.get_terminal_size())))
    temporary.replace(root / 'input')
"""


def measure(binary, directory, persistent, send, visible):
    profile = Profile(binary, directory)
    workload = directory / "responder.py"
    workload.write_text(RESPONDER)
    argv = (str(Path(sys.executable).resolve()), str(workload), str(directory))
    dimensions = ("--cols", "104", "--rows", "32")
    baseline_sockets = BENCH["private_core_sockets"]()

    def baseline_core():
        rows = BENCH["processes"]()
        children = BENCH["process_ids"](rows, [app.pid])
        return next((path for path in BENCH["private_core_sockets"]() - baseline_sockets
                     if children & BENCH["socket_roots"](path)), None)

    output = directory / "input"

    def key_sample(*, retry=False):
        output.unlink(missing_ok=True)
        sent = time.monotonic_ns()
        if retry:
            wait_for_key(lambda: send(app.pid, 0), output.is_file, "試行のキー応答がない")
        else:
            send(app.pid, 0)
            wait_for(output.is_file, "試行のキー応答がない", seconds=3)
        received, grid = output.read_text().split(" ", 1)
        assert int(received) >= sent
        return (int(received) - sent) / 1e6, grid

    def launch():
        if persistent:
            return profile.gui(operation, *dimensions)
        app = profile.spawn("--font-preset", "menlo", *dimensions, "--cmd", *argv)
        profile.guis.append(app)
        return app

    try:
        started = time.monotonic()
        operation = marker()
        if persistent:
            profile.cli("run", operation, *argv)
        app = launch()
        wait_for(lambda: visible(app.pid), "ウィンドウが表示されない")
        window_ms = (time.monotonic() - started) * 1000
        wait_for((directory / "ready").is_file, "PTYが起動しない")
        first, grid = key_sample(retry=True)
        usable_ms = (time.monotonic() - started) * 1000
        core = profile.socket if persistent else wait_for(baseline_core, "基準coreを特定できない")
        stats = MAC["idle"]([app.pid], core)
        samples = [key_sample() for _ in range(24)]
        grids = {size for _, size in samples}
        assert len(grids) == 1, grids
        latencies = [latency for latency, _ in samples]
        stats.update(
            condition="persistent" if persistent else "baseline",
            window_ms=round(window_ms, 2),
            usable_ms=round(usable_ms, 2),
            first_input_ms=round(first, 3),
            initial_grid=grid,
            grid=grids.pop(),
            input_p50_ms=round(statistics.median(latencies), 3),
            input_p95_ms=round(sorted(latencies)[22], 3),
        )
        QUIT["quit_application"](app.pid)
        assert app.wait(timeout=15) == 0
        if persistent:
            warm_started = time.monotonic()
            app = launch()
            wait_for(lambda: visible(app.pid), "ウィンドウが表示されない")
            key_sample(retry=True)
            stats["warm_usable_ms"] = round((time.monotonic() - warm_started) * 1000, 2)
            QUIT["quit_application"](app.pid)
            assert app.wait(timeout=15) == 0
        return stats
    finally:
        profile.cleanup()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("baseline", type=Path)
    parser.add_argument("candidate", type=Path)
    args = parser.parse_args()
    send = MAC["sender"]()
    visible = BENCH["window_detector"]()
    expected_grid = None
    for persistent in (False, True, True, False, False, True):
        with tempfile.TemporaryDirectory(prefix="uiterm-p29-m-", dir="/tmp") as path:
            binary = args.candidate if persistent else args.baseline
            stats = measure(binary.resolve(), Path(path), persistent, send, visible)
            if expected_grid is None:
                expected_grid = stats["grid"]
            elif stats["grid"] != expected_grid:
                raise SystemExit(f'試行間でPTYサイズが異なります: {expected_grid} / {stats["grid"]}')
            print(json.dumps(stats), flush=True)


if __name__ == "__main__":
    main()
