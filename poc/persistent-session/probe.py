#!/usr/bin/env python3
"""Exercise the local-session PoC in disposable profiles."""

import argparse
from concurrent.futures import ThreadPoolExecutor
import fcntl
import json
import os
from pathlib import Path
import runpy
import signal
import socket
import subprocess
import sys
import tempfile
import time
import uuid

REPO = Path(__file__).resolve().parents[2]
BENCH = runpy.run_path(str(REPO / "scripts/bench-app.py"))
QUIT = runpy.run_path(str(REPO / "scripts/test-macos-shutdown.py"))


def marker():
    return uuid.uuid4().hex[:24]


def wait_for(check, description, seconds=15):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        value = check()
        if value:
            return value
        time.sleep(0.025)
    raise AssertionError(description)


def wait_for_key(send, received, description, *, seconds=3):
    next_send = 0.0

    def check():
        nonlocal next_send
        if received():
            return True
        now = time.monotonic()
        if now >= next_send:
            send()
            next_send = now + 0.05
        return False

    wait_for(check, description, seconds)


def request(method, **params):
    return (json.dumps(dict(jsonrpc="2.0", id=1, method=method, params=params)) + "\n").encode()


def dial(path):
    stream = socket.socket(socket.AF_UNIX)
    stream.settimeout(10)
    try:
        stream.connect(str(path))
    except OSError:
        stream.close()
        raise
    return stream


def active(pid):
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return False
    return True


def isolated_env(root):
    env = dict(os.environ)
    for name in ("HOME", "XDG_CONFIG_HOME", "XDG_STATE_HOME", "XDG_DATA_HOME", "XDG_CACHE_HOME"):
        directory = root / name
        directory.mkdir(mode=0o700, exist_ok=True)
        env[name] = str(directory)
    return env


class Profile:
    def __init__(self, binary, directory):
        self.binary = binary
        self.name = "probe-" + marker()
        self.root = Path(f"/tmp/uiterm-poc-{os.geteuid()}") / self.name
        self.socket = self.root / "hc.sock"
        self.directory = directory
        self.env = isolated_env(directory)
        self.guis = []

    def spawn(self, *args):
        return subprocess.Popen(
            [self.binary, *args], cwd=self.directory, env=self.env, stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
        )

    def cli(self, *args, success=True):
        child = self.spawn("session", self.name, *args)
        stdout, stderr = child.communicate(timeout=60)
        assert child.returncode == (0 if success else 1), (args[:2], child.returncode, stderr)
        return json.loads(stdout) if success else stderr

    def rpc(self, method, **params):
        with dial(self.socket) as stream, stream.makefile("rb") as reader:
            stream.sendall(request(method, **params))
            reply = json.loads(reader.readline())
            assert "result" in reply, reply.get("error", {}).get("code")
            return reply["result"]

    def gui(self, operation, *args):
        app = self.spawn("--persistent-session", self.name, operation, "--font-preset", "menlo", *args)
        self.guis.append(app)
        return app

    def cleanup(self):
        for app in self.guis:
            if app.poll() is None:
                app.kill()
                app.wait(timeout=5)
            app.communicate()
        if self.socket.exists():
            self.cli("stop")
        if self.root.exists():
            for path in self.root.iterdir():
                assert path.is_file() and (path.name == "lock" or path.name.startswith("view-")), path
                path.unlink()
            self.root.rmdir()


def lost_run_reply(profile, argv):
    # Move the test core's listener aside and discard only the run reply.
    original = profile.socket.with_name("original.sock")
    core = dial(profile.socket)
    profile.socket.rename(original)
    try:
        with socket.socket(socket.AF_UNIX) as proxy, ThreadPoolExecutor(max_workers=1) as pool:
            proxy.settimeout(10)
            proxy.bind(str(profile.socket))
            proxy.listen()

            def deliver():
                while True:
                    incoming, _ = proxy.accept()
                    with incoming, incoming.makefile("rb") as reader, core.makefile("rb") as replies:
                        for line in reader:
                            core.sendall(line)
                            response = replies.readline()
                            if json.loads(line)["method"] == "terminal.run":
                                return json.loads(response)["result"]
                            incoming.sendall(response)

            forward = pool.submit(deliver)
            failure = profile.cli("run", "lost", *argv, success=False)
            result = forward.result(timeout=10)
            assert "unconfirmed" in failure, failure
    finally:
        core.close()
        profile.socket.unlink(missing_ok=True)
        original.rename(profile.socket)
    return result


WORKLOAD = """
token=$1
(
    while :; do
        phase=$(cat "$2")
        printf 'tick-%s-%s\\n' "$token" "$phase"
        sleep "$3"
    done
) &
while IFS= read -r key; do
    printf 'key-%s-%s-%s\\n' "$token" "$(cat "$2")" "$key"
done
"""


def verify(binary, directory, macos):
    profile = Profile(binary, directory)
    other = Profile(binary, directory)
    phase_file = directory / "phase"
    phase_file.write_text(marker())
    tokens = [marker(), marker()]
    commands = [
        ("/bin/sh", "-c", WORKLOAD, "probe", token, str(phase_file), delay)
        for token, delay in zip(tokens, ("0.2", "0.3"), strict=True)
    ]
    try:
        start = ["session", profile.name, "run", "alpha", *commands[0]]
        racers = [profile.spawn(*start) for _ in range(2)]
        for child in racers:
            child.communicate(timeout=45)
        assert sorted(child.returncode for child in racers) == [0, 1]
        alpha = profile.cli("inspect", "alpha")
        beta = profile.cli("run", "beta", *commands[1])
        assert alpha["argv"] == list(commands[0])
        assert beta["argv"] == list(commands[1])
        listed = {terminal["address"]: terminal["argv"] for terminal in profile.cli("list")}
        assert listed[beta["address"]] == list(commands[1])
        initial = profile.cli("status")
        assert initial["live"] == 2
        assert profile.root.stat().st_mode & 0o777 == 0o700

        def check_terminals(event, term_pairs=((0, "alpha"), (1, "beta"))):
            phase = marker()
            phase_file.write_text(phase)
            for index, name in term_pairs:
                expected = (alpha, beta)[index]
                got = profile.cli("inspect", name)
                for field in ("address", "created_ms", "pid", "labels"):
                    assert got[field] == expected[field], (name, field)
                assert got["state"] == "live"
                text = f"tick-{tokens[index]}-{phase}"
                wait_for(lambda: text in profile.rpc("terminal.read", terminal=got["address"])["text"], event)
            assert profile.cli("status")["core"]["id"] == initial["core"]["id"]
            print(event, flush=True)

        check_terminals("同時起動後に別々のPTYを確認")
        foreign = other.cli("run", "alpha", "/bin/sleep", "120")
        assert other.cli("status")["core"]["id"] != initial["core"]["id"]

        for endpoint in (other.socket, profile.socket):
            assert endpoint.is_socket()
        os.kill(initial["pid"], signal.SIGSTOP)
        try:
            before = profile.socket.stat().st_ino
            profile.cli("run", "blocked", "/bin/false", success=False)
            assert profile.socket.stat().st_ino == before
        finally:
            os.kill(initial["pid"], signal.SIGCONT)
        assert profile.cli("status")["pid"] == initial["pid"]
        print("応答しないcoreのソケットを維持", flush=True)

        lost = lost_run_reply(profile, ("/bin/sleep", "120"))
        assert profile.cli("inspect", "lost")["address"] == lost["address"]
        profile.cli("run", "lost", "/bin/false", success=False)
        assert profile.cli("status")["live"] == 3
        assert profile.cli("kill", "lost")["state"] == "finished"
        print("run応答喪失をラベル照合で解決", flush=True)

        holder_socket, = profile.root.glob("hc.holder.*.sock")
        holder_record = profile.root / "st/herdr-core/uiterm" / f"verified-{holder_socket.name}"
        backup = holder_record.with_suffix(".saved")
        holder_record.rename(backup)
        holder_record.mkdir()
        try:
            child = profile.spawn("session", profile.name, "run", "record-error", "/bin/sleep", "120")
            stdout, stderr = child.communicate(timeout=60)
            assert child.returncode == 0, stderr
            assert "could not record holder endpoints" in stderr, stderr
            created = json.loads(stdout)
            assert profile.cli("inspect", "record-error")["address"] == created["address"]
        finally:
            holder_record.rmdir()
            backup.rename(holder_record)
        assert profile.cli("kill", "record-error")["state"] == "finished"
        print("holderの記録に失敗しても端末の作成結果を返す", flush=True)

        if macos:
            sender = runpy.run_path(str(REPO / "poc/herdr-session-sharing/macos.py"))["sender"]()
            visible = BENCH["window_detector"]()

            def attach(name, index):
                app = profile.gui(name, "--cols", "94")
                wait_for(lambda: visible(app.pid), "GUIが表示されない")
                address = (alpha, beta)[index]["address"]
                phase = marker()
                phase_file.write_text(phase)
                expected = f"key-{tokens[index]}-{phase}-a"

                def send_key():
                    sender(app.pid, 0)  # ANSI A
                    sender(app.pid, 36)  # Return

                wait_for_key(
                    send_key,
                    lambda: expected in profile.rpc("terminal.read", terminal=address)["text"],
                    "GUI入力が既存PTYに届かない",
                )
                return app

            app = attach("alpha", 0)
            QUIT["close_window"](app.pid)
            assert app.wait(timeout=15) == 0
            check_terminals("最終ウィンドウを閉じて起動元へ復帰")
            app = attach("alpha", 0)
            QUIT["quit_application"](app.pid)
            assert app.wait(timeout=15) == 0
            check_terminals("macOSの終了要求後も同じPTYで継続")
            app = attach("alpha", 0)
            sender(app.pid, 12, 1 << 20)  # Cmd+Q
            assert app.wait(timeout=15) == 0
            check_terminals("Cmd+Q後も同じPTYで継続")
            app = attach("beta", 1)
            app.kill()
            assert app.wait(timeout=15) == -signal.SIGKILL
            check_terminals("GUIのSIGKILL後も同じPTYで継続")
            app = attach("beta", 1)
            QUIT["close_window"](app.pid)
            assert app.wait(timeout=15) == 0
            print("起動し直したGUIから同じPTYに入力", flush=True)

        holder = initial["holder"]["pid"]
        os.kill(initial["pid"], signal.SIGKILL)

        def recovered():
            try:
                status = profile.cli("status")
            except AssertionError:
                return False
            return status["pid"] != initial["pid"] and status["holder"]["pid"] == holder

        wait_for(recovered, "holderがcoreを復旧しない", seconds=30)
        check_terminals("coreのSIGKILL後にholderが復旧し同じPTYを継続")
        killed = profile.cli("kill", "alpha")
        assert killed["state"] == "finished"
        assert killed["argv"] == list(commands[0])
        wait_for(lambda: not active(alpha["pid"]), "停止したPTYが残存")
        check_terminals("個別停止後も残りのPTYが継続", ((1, "beta"),))

        # Kill the other profile's holder. The core reports a lost terminal without replay.
        holder_lost = other.cli("status")["holder"]["pid"]
        os.kill(holder_lost, signal.SIGKILL)

        def lost_holder():
            terminal = other.cli("inspect", "alpha")
            return terminal["state"] == "finished" and terminal["reason"] == "holder_lost"

        wait_for(lost_holder, "holder障害が終了として報告されない")
        wait_for(lambda: not active(foreign["pid"]), "holder障害後にPTYが残存")
        check_terminals("別プロファイルのholder障害を分離", ((1, "beta"),))

        stopping_pid = profile.cli("status")["pid"]
        os.kill(stopping_pid, signal.SIGSTOP)
        probe = profile.spawn("session", profile.name, "stop")
        try:
            def compete():
                with (profile.root / "lock").open() as lock:
                    try:
                        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
                    except BlockingIOError:
                        return True
                    return False

            wait_for(compete, "停止の排他区間を観測できない", seconds=3)
            failure = profile.cli("run", "stop-race", "/bin/false", success=False)
            assert "profile lock" in failure, failure
        finally:
            os.kill(stopping_pid, signal.SIGCONT)
        stdout, stderr = probe.communicate(timeout=60)
        assert probe.returncode == 0, stderr
        assert json.loads(stdout)["stopped"] is True
        assert not profile.socket.exists()
        assert not list(profile.root.glob("hc.holder*"))
        assert not (profile.root / "st").exists()
        wait_for(lambda: not active(beta["pid"]) and not active(holder), "全停止後にPTYまたはholderが残存")
        assert other.cli("status")["core"]["id"] != initial["core"]["id"]
        print("停止との競合、全停止時の回収、プロファイル分離を確認", flush=True)
    finally:
        try:
            profile.cleanup()
        finally:
            other.cleanup()


def verify_endpoints(binary, directory):
    profile = Profile(binary, directory)
    profile.cli("status", success=False)
    with socket.socket(socket.AF_UNIX) as foreign:
        foreign.bind(str(profile.socket))
        foreign.listen()
        inode = profile.socket.stat().st_ino
        profile.cli("start", success=False)
        assert profile.socket.stat().st_ino == inode
    try:
        profile.cli("start", success=False)
        assert profile.socket.stat().st_ino == inode
    finally:
        profile.socket.unlink()

    foreign_holder = profile.root / "hc.holder.probe.sock"
    with socket.socket(socket.AF_UNIX) as foreign:
        foreign.bind(str(foreign_holder))
        inode = foreign_holder.stat().st_ino
    try:
        failure = profile.cli("start", success=False)
        assert "unrecognized holder endpoint" in failure, failure
        assert foreign_holder.stat().st_ino == inode
    finally:
        foreign_holder.unlink(missing_ok=True)
        if profile.socket.exists():
            profile.cli("stop")

    try:
        previous = profile.cli("start")
        alias = profile.name.upper()
        alias_root = profile.root.with_name(alias)
        if alias_root.exists():
            rejected = profile.spawn("session", alias, "status")
            _, stderr = rejected.communicate(timeout=10)
            assert rejected.returncode == 1 and "profile name case mismatch" in stderr, stderr
            assert profile.cli("status")["pid"] == previous["pid"]
        stale = profile.socket.stat()
        os.kill(previous["pid"], signal.SIGKILL)
        wait_for(lambda: not active(previous["pid"]), "停止したcoreが残存")
        failure = profile.cli("stop", success=False)
        assert "cannot connect to profile core; preserved profile state" in failure, failure
        assert profile.socket.stat() == stale
        assert (profile.root / "st").is_dir()
        recovered = profile.cli("start")
        assert recovered["pid"] != previous["pid"]
        assert recovered["core"]["id"] == previous["core"]["id"]
        assert profile.socket.stat() != stale
        assert profile.cli("stop")["stopped"] is True
        assert not (profile.root / "st").exists()
        print("core不在時の状態を保持し、確認済みソケットから復旧して停止", flush=True)
    finally:
        profile.cleanup()


def verify_foreign_holder_is_preserved(binary, directory):
    profile = Profile(binary, directory)
    foreign_holder = profile.root / "hc.holder.probe.sock"
    try:
        profile.cli("start")
        with socket.socket(socket.AF_UNIX) as foreign:
            foreign.bind(str(foreign_holder))
            foreign.listen()
            inode = foreign_holder.stat().st_ino
            profile.cli("run", "alpha", "/bin/sleep", "120")
        failure = profile.cli("stop", success=False)
        assert "holder cleanup unconfirmed" in failure, failure
        assert foreign_holder.stat().st_ino == inode
    finally:
        foreign_holder.unlink(missing_ok=True)
        if not profile.socket.exists() and (profile.root / "st").exists():
            profile.cli("start")
        profile.cleanup()



def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--macos", action="store_true")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="uiterm-p29-", dir="/tmp") as path:
        verify_endpoints(args.binary.resolve(), Path(path))
        verify_foreign_holder_is_preserved(args.binary.resolve(), Path(path))
        verify(args.binary.resolve(), Path(path), args.macos)


if __name__ == "__main__":
    main()
