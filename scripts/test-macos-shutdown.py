#!/usr/bin/env python3
"""Exercise isolated macOS app shutdown paths in a GUI session."""

import errno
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


def quit_application(pid):
    script = '''ObjC.import("AppKit");
const application = $.NSRunningApplication.runningApplicationWithProcessIdentifier(PID);
if (ObjC.unwrap(application) === undefined || !application.terminate) {
    throw new Error("could not request application termination");
}
'''.replace("PID", str(pid))
    return subprocess.Popen(
        [
            "/usr/bin/osascript", "-l", "JavaScript", "-e", script,
        ],
        stdout=subprocess.DEVNULL,
    )


def release_startup_fifo(path, timeout=5):
    deadline = time.monotonic() + timeout
    while True:
        try:
            descriptor = os.open(path, os.O_WRONLY | os.O_NONBLOCK)
        except OSError as error:
            if error.errno != errno.ENXIO:
                raise
            if time.monotonic() >= deadline:
                raise AssertionError("startup FIFO reader did not become available") from error
            time.sleep(0.05)
        else:
            try:
                os.write(descriptor, b"continue\n")
            finally:
                os.close(descriptor)
            return


def check_shutdown(binary, during_startup=False, platform_quit=False, signal=None):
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
        quit_request = None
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

                if platform_quit:
                    quit_request = quit_application(pid)
                    time.sleep(0.25)
                    if pid not in processes():
                        raise AssertionError("application quit before startup was released")
                else:
                    close_window(pid)

                if during_startup:
                    if int(version_pid.read_text()) not in processes():
                        raise AssertionError("shutdown request missed the startup window")
                    if signal is not None:
                        os.kill(pid, signal)
                    release_startup_fifo(version_release)

                if platform_quit:
                    if quit_request.wait(timeout=10) != 0:
                        raise AssertionError("platform quit request failed")

                try:
                    output, _ = shell.communicate(timeout=10)
                except subprocess.TimeoutExpired:
                    running = processes()
                    remaining = {tracked for tracked in {pid} | children if tracked in running}
                    roles = {
                        pid: "app",
                        supervisor: "supervisor",
                        core: "core during readiness check",
                        session_pid: "version check" if during_startup else "PTY command",
                    }
                    if during_startup and serve_pid.exists():
                        roles[int(serve_pid.read_text())] = "serve core"
                    raise AssertionError(
                        f"shell still waiting after shutdown, app alive: {pid in running}, "
                        f"surviving tracked PIDs: {[(p, roles.get(p)) for p in remaining]}",
                    ) from None
                expected = 128 + signal if signal is not None else 0
                if shell.returncode != expected or output.strip() != f"shell resumed: {expected}":
                    raise AssertionError(f"unexpected shell result: {output!r}")
                if during_startup:
                    for path in (pty_pid, serve_pid):
                        if path.exists() and (text := path.read_text().strip()):
                            children.add(int(text))
                tracked_pids.update(children)
                if remaining := ({pid} | children) & processes().keys():
                    raise AssertionError(f"shutdown left processes alive: {remaining}")
                phase = "during startup" if during_startup else "with a running PTY"
                print(f"{phase}: {output.strip()} (app and dedicated processes exited)")
            finally:
                if quit_request is not None and quit_request.poll() is None:
                    quit_request.terminate()
                    quit_request.wait(timeout=5)
                for path in (app_pid, pty_pid):
                    if path.exists():
                        if text := path.read_text().strip():
                            tracked_pids.add(int(text))
                if during_startup:
                    for path in (version_pid, serve_pid):
                        if path.exists():
                            if text := path.read_text().strip():
                                tracked_pids.add(int(text))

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
    check_shutdown(binary, during_startup=True, platform_quit=True)
    check_shutdown(binary, during_startup=True, signal=SIGTERM)
