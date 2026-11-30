#!/usr/bin/env python3
"""Exercise isolated macOS app shutdown paths in a GUI session."""

import errno
import os
from pathlib import Path
import subprocess
import sys
import tempfile
from signal import SIGINT, SIGKILL, SIGTERM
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
    subprocess.run(
        ["/usr/bin/osascript", "-l", "JavaScript", "-e", script],
        check=True,
        stdout=subprocess.DEVNULL,
        timeout=10,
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


def collect_pid_roles(pid_files, observed):
    roles = observed.copy()
    for role, path in pid_files.items():
        if path.exists() and (value := path.read_text().strip()):
            roles[int(value)] = role
    return roles


def check_shutdown(
    binary, *, during_startup=False, platform_quit=False, signal=None, close_first=False,
):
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

        stderr_path = root / "app-stderr"
        if platform_quit:
            env["UITERM_TEST_SHUTDOWN_TRACE"] = "1"

        app_pid = root / "app-pid"
        pty_pid = root / "pty-pid"
        pid_files = {"app": app_pid, "PTY command": pty_pid}
        if during_startup:
            version_pid = root / "version-pid"
            serve_pid = root / "serve-pid"
            pid_files.update({"version check": version_pid, "serve core": serve_pid})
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

        with stderr_path.open("w") as app_stderr, subprocess.Popen(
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
            stderr=app_stderr if platform_quit else None,
            text=True,
            start_new_session=True,
        ) as shell:
            pid = None
            observed = {shell.pid: "launching shell"}
            try:
                pid = int(wait_for(
                    lambda: app_pid.exists() and app_pid.read_text().strip(), "missing app PID",
                ))
                ready_pid = version_pid if during_startup else pty_pid
                wait_for(
                    lambda: ready_pid.exists() and ready_pid.read_text().strip(),
                    "core version check or PTY did not start",
                )
                tree = processes()
                supervisor, = [child for child, parent in tree.items() if parent == pid]
                core, = [child for child, parent in tree.items() if parent == supervisor]
                observed.update({supervisor: "supervisor", core: "core during readiness check"})

                if close_first or not platform_quit:
                    close_window(pid)
                if close_first:
                    wait_for(
                        lambda: "uiterm: app shutdown wait\n" in stderr_path.read_text(),
                        "app did not enter its shutdown wait before platform quit",
                    )
                if platform_quit:
                    quit_application(pid)
                    wait_for(
                        lambda: "uiterm: platform shutdown wait\n" in stderr_path.read_text(),
                        "platform quit callback did not enter its shutdown wait",
                    )

                if during_startup:
                    if int(version_pid.read_text()) not in processes():
                        raise AssertionError("shutdown request missed the startup window")
                    if signal is not None:
                        os.kill(pid, signal)
                    release_startup_fifo(version_release)

                try:
                    output, _ = shell.communicate(timeout=10)
                except subprocess.TimeoutExpired:
                    running = processes()
                    roles = collect_pid_roles(pid_files, observed)
                    remaining = roles.keys() & running.keys()
                    raise AssertionError(
                        f"shell still waiting after shutdown, app alive: {pid in running}, "
                        f"surviving tracked PIDs: {[(p, roles[p]) for p in remaining]}",
                    ) from None
                expected = 128 + signal if signal is not None else 0
                if shell.returncode != expected or output.strip() != f"shell resumed: {expected}":
                    raise AssertionError(f"unexpected shell result: {output!r}")
                if remaining := collect_pid_roles(pid_files, observed).keys() & processes().keys():
                    raise AssertionError(f"shutdown left processes alive: {remaining}")
                phase = "during startup" if during_startup else "with a running PTY"
                print(f"{phase}: {output.strip()} (app and dedicated processes exited)")
            except BaseException:
                if platform_quit:
                    sys.stderr.write(stderr_path.read_text(errors="replace"))
                raise
            finally:
                tracked_pids = collect_pid_roles(pid_files, observed).keys()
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
    for signal in (SIGINT, SIGTERM):
        check_shutdown(binary, during_startup=True, signal=signal)
    check_shutdown(binary, during_startup=True, platform_quit=True, close_first=True)
