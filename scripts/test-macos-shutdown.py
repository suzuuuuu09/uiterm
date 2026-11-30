#!/usr/bin/env python3
"""Exercise the product window's close button in a macOS GUI session."""

import os
from pathlib import Path
import subprocess
import sys
import tempfile
from signal import SIGKILL, SIGTERM
import time


def processes():
    rows = subprocess.check_output(["ps", "-axo", "pid=,ppid="], text=True)
    return {int(pid): int(parent) for pid, parent in map(str.split, rows.splitlines())}


def wait_for(check, error):
    deadline = time.monotonic() + 15
    while time.monotonic() < deadline:
        if result := check():
            return result
        time.sleep(0.05)
    raise AssertionError(error)


def close_window(pid):
    subprocess.run(
        [
            "/usr/bin/osascript", "-e", f'''tell application "System Events"
    tell (first application process whose unix id is {pid})
        repeat 40 times
            if exists window 1 then
                click (first button of window 1 whose subrole is "AXCloseButton")
                return
            end if
            delay 0.05
        end repeat
        error "uiterm window did not become available"
    end tell
end tell
''',
        ],
        check=True,
        stdout=subprocess.DEVNULL,
        timeout=15,
    )


def check_shutdown(binary, during_startup=False):
    with tempfile.TemporaryDirectory(prefix="uiterm-shutdown-", dir="/tmp") as directory:
        root = Path(directory)
        env = os.environ.copy()
        for name in (
            "HOME", "XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_CACHE_HOME",
            "XDG_RUNTIME_DIR", "TMPDIR",
        ):
            path = root / name
            path.mkdir(mode=0o700)
            env[name] = str(path)

        app_pid = root / "app-pid"
        pty_pid = root / "pty-pid"
        tracked_pids = set()
        if during_startup:
            version_pid = root / "version-pid"
            serve_pid = root / "serve-pid"
            version_release = root / "version-release"
            os.mkfifo(version_release)
            wrapper = root / "slow-core"
            wrapper.write_text("""#!/bin/sh
if [ "$1" = "--version" ]; then
    echo "$$" > "$UITERM_TEST_VERSION_PID"
    IFS= read -r _ < "$UITERM_TEST_VERSION_RELEASE"
fi
if [ "$1" = "serve" ]; then
    echo "$$" > "$UITERM_TEST_SERVE_PID"
fi
exec "$UITERM_TEST_REAL_CORE" "$@"
""")
            wrapper.chmod(0o700)
            env["UITERM_TEST_VERSION_PID"] = str(version_pid)
            env["UITERM_TEST_SERVE_PID"] = str(serve_pid)
            env["UITERM_TEST_VERSION_RELEASE"] = str(version_release)
            env["UITERM_TEST_REAL_CORE"] = env["HERDR_CORE_BIN"]
            env["HERDR_CORE_BIN"] = str(wrapper)

        with subprocess.Popen(
            [
                "/bin/sh", "-c", """
/bin/sh -c 'echo "$$" > "$1"; shift; exec "$@"' sh "$@"
status=$?
echo "shell resumed: $status"
exit "$status"
""",
                "sh", str(app_pid), str(binary), "--cwd", directory, "--cmd",
                "/bin/sh", "-c", 'echo "$$" > "$1"; exec /bin/sleep 60',
                "sh", str(pty_pid),
            ],
            env=env,
            stdout=subprocess.PIPE,
            text=True,
            start_new_session=True,
        ) as shell:
            pid = None
            tracked_pids.add(shell.pid)
            try:
                pid = int(wait_for(
                    lambda: app_pid.exists() and app_pid.read_text().strip(), "missing app PID",
                ))
                ready_pid = version_pid if during_startup else pty_pid
                session_pid = int(wait_for(
                    lambda: ready_pid.exists() and ready_pid.read_text().strip(),
                    "core version check or PTY did not start",
                ))
                tree = processes()
                supervisor, = [child for child, parent in tree.items() if parent == pid]
                core, = [child for child, parent in tree.items() if parent == supervisor]
                children = {session_pid, core, supervisor}
                tracked_pids.update({pid, *children})

                close_window(pid)
                if during_startup:
                    if int(version_pid.read_text()) not in processes():
                        raise AssertionError("close request missed the startup window")
                    with version_release.open("w") as release:
                        release.write("continue\n")

                try:
                    output, _ = shell.communicate(timeout=10)
                except subprocess.TimeoutExpired:
                    remaining = children & processes().keys()
                    raise AssertionError(
                        f"shell still waiting after close, surviving child PIDs: {remaining}",
                    ) from None
                if shell.returncode != 0 or output.strip() != "shell resumed: 0":
                    raise AssertionError(f"unexpected shell result: {output!r}")
                if during_startup and pty_pid.exists():
                    children.add(int(pty_pid.read_text()))
                if during_startup and serve_pid.exists():
                    children.add(int(serve_pid.read_text()))
                tracked_pids.update(children)
                if remaining := ({pid} | children) & processes().keys():
                    raise AssertionError(f"shutdown left processes alive: {remaining}")
                phase = "during startup" if during_startup else "with a running PTY"
                print(f"{phase}: {output.strip()} (app and dedicated processes exited)")
            finally:
                for path in (app_pid, pty_pid):
                    if path.exists():
                        tracked_pids.add(int(path.read_text()))
                if during_startup:
                    for path in (version_pid, serve_pid):
                        if path.exists():
                            tracked_pids.add(int(path.read_text()))

                alive = tracked_pids & processes().keys()
                for survivor in alive:
                    try:
                        os.kill(survivor, SIGTERM)
                    except ProcessLookupError:
                        pass
                deadline = time.monotonic() + 2
                while alive and time.monotonic() < deadline:
                    time.sleep(0.05)
                    alive = tracked_pids & processes().keys()
                for survivor in alive:
                    try:
                        os.kill(survivor, SIGKILL)
                    except ProcessLookupError:
                        pass
                shell.wait(timeout=5)


if __name__ == "__main__":
    binary = Path(sys.argv[1]).resolve(strict=True)
    check_shutdown(binary)
    check_shutdown(binary, during_startup=True)
