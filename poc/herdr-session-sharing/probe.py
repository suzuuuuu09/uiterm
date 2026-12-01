#!/usr/bin/env python3
"""Run an isolated Herdr TUI / uiterm session-sharing probe on Unix."""

import argparse
import base64
from contextlib import contextmanager
import errno
import fcntl
import json
import os
from pathlib import Path
import pty
import select
import signal
from shlex import quote
import shutil
import socket
import struct
import subprocess
import sys
import tempfile
import termios
import time
import uuid


def wait_for(callback, seconds=10):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        if result := callback():
            return result
        time.sleep(0.025)
    raise TimeoutError("検証条件を待機中にタイムアウトしました")


def finish(process):
    if process.poll() is None:
        process.terminate()
        try:
            process.wait(timeout=5)
        except subprocess.TimeoutExpired:
            process.kill()
            process.wait()


class Lab:
    def __init__(self, root, herdr):
        self.root = root
        self.herdr = herdr
        self.socket = root / "api.sock"
        # GUI processes need the compositor's environment. Herdr CLI and panes do not.
        self.env = {
            "PATH": os.environ["PATH"],
            "HOME": str(root),
            "TMPDIR": str(root),
            "SHELL": "/bin/sh",
            "LANG": "en_US.UTF-8" if sys.platform == "darwin" else "C.UTF-8",
            "TERM": "xterm-256color",
            "HERDR_SOCKET_PATH": str(self.socket),
            "CODEX_HOME": str(root / "codex"),
        }
        (root / "codex").mkdir(mode=0o700)
        for key in ("CONFIG", "STATE", "DATA", "CACHE", "RUNTIME"):
            directory = root / key.lower()
            directory.mkdir(mode=0o700)
            self.env[f"XDG_{key}_HOME" if key != "RUNTIME" else "XDG_RUNTIME_DIR"] = str(directory)
        config = root / "config" / "herdr"
        config.mkdir()
        (config / "config.toml").write_text(
            'onboarding = false\n[terminal]\ndefault_shell = "/bin/sh"\n'
        )

    @contextmanager
    def rpc_line(self, method, **params):
        with socket.socket(socket.AF_UNIX) as connection:
            connection.settimeout(5)
            connection.connect(str(self.socket))
            request = {"id": "probe", "method": method, "params": params}
            connection.sendall(json.dumps(request).encode() + b"\n")
            with connection.makefile("rb") as response:
                message = json.loads(response.readline(8 * 1024 * 1024))
                if message.get("id") != "probe" or "error" in message:
                    raise RuntimeError(f"{method}: {message.get('error')}")
                yield message["result"], response

    def rpc(self, method, **params):
        with self.rpc_line(method, **params) as (result, _):
            return result

    @contextmanager
    def terminal(self, *args):
        pid, fd = pty.fork()
        if pid == 0:
            os.chdir(self.root)
            os.execve(self.herdr, [self.herdr, *args], self.env)
        terminal = Terminal(fd)
        try:
            yield terminal
        finally:
            os.close(fd)
            # Leaving this PTY hangs up the child client. The server has its own process.
            os.waitpid(pid, 0)

    def snapshot(self):
        return self.rpc("session.snapshot")["snapshot"]

    def pane(self):
        snapshot = self.snapshot()
        return next((pane for pane in snapshot["panes"]
                     if pane["pane_id"] == snapshot.get("focused_pane_id")), None)

    def read(self, pane, source="recent"):
        result = self.rpc("pane.read", pane_id=pane, source=source, lines=100)
        return result["read"]["text"]

    def await_text(self, pane, text):
        wait_for(lambda: text in self.read(pane))

    def gui(self, uiterm, *args):
        clean = [f"{key}={value}" for key, value in self.env.items()]
        env = os.environ.copy()
        env.update({key: value for key, value in self.env.items() if key != "XDG_RUNTIME_DIR"})
        return subprocess.Popen(
            [uiterm, "--cmd", "/usr/bin/env", "-i", *clean, *args],
            env=env, cwd=self.root, stdin=subprocess.DEVNULL,
        )


class Terminal:
    def __init__(self, fd):
        self.fd = fd
        self.resize(32, 106)

    def resize(self, rows, cols):
        fcntl.ioctl(self.fd, termios.TIOCSWINSZ, struct.pack("HHHH", rows, cols, 0, 0))

    def send(self, data):
        os.write(self.fd, data)

    def see(self, marker, seconds=10):
        pending = b""
        deadline = time.monotonic() + seconds
        while time.monotonic() < deadline:
            if not select.select([self.fd], [], [], 0.1)[0]:
                continue
            try:
                data = os.read(self.fd, 65536)
            except OSError as err:
                if err.errno != errno.EIO:
                    raise
                break
            if not data:
                break
            pending += data
            if marker in pending:
                return
            pending = pending[-65536:]
        raise RuntimeError(f"クライアント画面に検証マーカーが表示されませんでした ({marker!r})")


class Controller:
    def __init__(self, lab, pane):
        self.process = subprocess.Popen(
            [lab.herdr, "terminal", "session", "control", pane, "--cols", "106", "--rows", "32"],
            cwd=lab.root, env=lab.env, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
        )
        self.pending = b""

    def __enter__(self):
        return self

    def __exit__(self, *_):
        try:
            if self.process.poll() is None:
                self.send("terminal.release")
                self.process.wait(timeout=3)
        finally:
            finish(self.process)
            self.process.stdin.close()
            self.process.stdout.close()

    def send(self, kind, **fields):
        self.process.stdin.write(json.dumps({"type": kind, **fields}).encode() + b"\n")
        self.process.stdin.flush()

    def input(self, data):
        self.send("terminal.input", bytes=base64.b64encode(data).decode())

    def see(self, marker):
        deadline = time.monotonic() + 10
        while time.monotonic() < deadline:
            line, end, tail = self.pending.partition(b"\n")
            if end:
                self.pending = tail
                message = json.loads(line)
                if message["type"] == "terminal.closed":
                    raise RuntimeError(message["reason"])
                if message["type"] == "terminal.frame" and marker in base64.b64decode(message["bytes"]):
                    return
            elif select.select([self.process.stdout], [], [], 0.1)[0]:
                chunk = os.read(self.process.stdout.fileno(), 65536)
                if not chunk:
                    break
                self.pending += chunk
                if len(self.pending) > 32 * 1024 * 1024:
                    raise RuntimeError("画面フレームが大きすぎます")
        raise RuntimeError(f"画面フレームに検証マーカーがありません ({marker!r})")


def verify(lab, uiterm, macos):
    nonce = uuid.uuid4().hex[:10]
    with lab.terminal() as tui:
        tui.see(b"\x1b")
        if lab.pane() is None:
            tui.send(b"\x02N")
        pane = wait_for(lab.pane)
        pane_id, terminal_id = pane["pane_id"], pane["terminal_id"]
        graph = lab.snapshot()
        if not any(workspace["workspace_id"] == pane["workspace_id"] for workspace in graph["workspaces"]):
            raise RuntimeError("選択PaneのWorkspaceがスナップショットに見つかりません")
        if not any(tab["tab_id"] == pane["tab_id"] for tab in graph["tabs"]):
            raise RuntimeError("選択PaneのTabがスナップショットに見つかりません")
        wait_for(lambda: lab.read(pane_id, "visible").strip())
        # Split the marker in the command so an echoed command cannot satisfy the check.
        lab.rpc("pane.send_input", pane_id=pane_id,
                text=f"tag={nonce}; printf 'proof_%s:%s\\n' \"$tag\" \"$$\"", keys=["enter"])
        lab.await_text(pane_id, f"proof_{nonce}:")
        identity = next(line for line in lab.read(pane_id).splitlines() if line.startswith(f"proof_{nonce}:"))
    print("TUI → 公開API: Workspace / Tab / Pane とシェルの固有値を取得", flush=True)

    with Controller(lab, pane_id) as attached:
        attached.see(identity.encode())
        with lab.terminal("terminal", "attach", terminal_id) as second:
            second.see(b"already")
        attached.send("terminal.resize", cols=91, rows=27)
        attached.input(b"stty size\r")
        lab.await_text(pane_id, "27 91")

        nvim = quote(shutil.which("nvim"))
        attached.input(f"{nvim} --clean -c 'call setline(1, \"Probe\" . \"Neovim\")'\r".encode())
        wait_for(lambda: "ProbeNeovim" in lab.read(pane_id, "visible"))
        attached.input(b"Go" + "日本語".encode())
        wait_for(lambda: "-- INSERT --" in lab.read(pane_id, "visible"))
        wait_for(lambda: "日本語" in lab.read(pane_id, "visible"))
        attached.input(b"\x1b")
        wait_for(lambda: "-- INSERT --" not in lab.read(pane_id, "visible"))
        attached.input(b":wq! nvim-probe.txt\r")
        wait_for((lab.root / "nvim-probe.txt").is_file)
        if "日本語" not in (lab.root / "nvim-probe.txt").read_text():
            raise RuntimeError("Neovimの保存結果に入力した日本語がありません")
        attached.input(b"printf 'shell_%s\\n' \"$tag\"\r")
        attached.see(f"shell_{nonce}".encode())
    print("JSON制御CLI: 入力、リサイズ、競合拒否、Neovim の編集を確認", flush=True)

    history_marker = f"history_{nonce}"
    lab.rpc("pane.send_input", pane_id=pane_id,
            text='printf "history_%s\\n" "$tag"', keys=["enter"])
    wait_for(lambda: history_marker in lab.read(pane_id, "visible"))
    lab.rpc("pane.send_input", pane_id=pane_id, text="yes padding | head -80", keys=["enter"])
    wait_for(lambda: history_marker not in lab.read(pane_id, "visible"))
    lab.await_text(pane_id, history_marker)
    print("画面外へ移動した行を履歴APIで再取得", flush=True)
    verify_events(lab, pane)

    if uiterm:
        for crash in (False, True):
            client_log = lab.root / "config/herdr/herdr-client.log"
            log_offset = client_log.stat().st_size
            app = lab.gui(uiterm, lab.herdr, "terminal", "attach", terminal_id)
            try:
                # Wait for the GUI client handshake before testing ownership.
                def connected():
                    with client_log.open("rb") as stream:
                        stream.seek(log_offset)
                        return b"handshake succeeded version=22" in stream.read(65536)

                wait_for(connected)
                wait_for(lambda: attachment_owned(lab, terminal_id))
                if macos:
                    greeting = "crash" if crash else "close"
                    lab.rpc("pane.send_input", pane_id=pane_id,
                            text=(f"printf 'ready_%s:%s\\n' \"$tag\" {greeting}; "
                                  f"read answer; printf '{greeting}_%s:%s\\n' \"$tag\" \"$answer\""),
                            keys=["enter"])
                    lab.await_text(pane_id, f"ready_{nonce}:{greeting}")
                    send = macos.sender()
                    send(app.pid, 0)
                    send(app.pid, 36)
                    lab.await_text(pane_id, f"{greeting}_{nonce}:a")
                if crash:
                    app.kill()
                    status = app.wait(timeout=5)
                    expected_status = -signal.SIGKILL
                else:
                    if macos:
                        send(app.pid, 12, 1 << 20)  # Cmd+Q
                    else:
                        input("uiterm にシェルの画面が表示されたら、ウィンドウを閉じて Enter を押してください。")
                    status = app.wait(timeout=10)
                    expected_status = 0
                if status != expected_status:
                    raise RuntimeError(f"uitermの終了コードが一致しません（期待値 {expected_status}、実際 {status}）")
            finally:
                finish(app)
            check_return(lab, pane, identity)
    else:
        check_return(lab, pane, identity)


def verify_events(lab, pane):
    operations = (
        "workspace.created", "workspace.moved", "workspace.closed",
        "tab.created", "tab.moved", "tab.closed",
        "pane.created", "pane.moved", "pane.closed", "pane.agent_status_changed",
    )
    subscriptions = [{"type": event} for event in operations[:-1]]
    subscriptions.append({"type": operations[-1], "pane_id": pane["pane_id"]})
    with lab.rpc_line("events.subscribe", subscriptions=subscriptions) as (_, stream):
        workspace = lab.rpc("workspace.create", cwd=str(lab.root))["workspace"]["workspace_id"]
        lab.rpc("workspace.move", workspace_id=workspace, insert_index=0)
        tab = lab.rpc("tab.create", workspace_id=workspace)["tab"]["tab_id"]
        lab.rpc("tab.move", tab_id=tab, insert_index=0)
        other = lab.rpc("pane.split", target_pane_id=pane["pane_id"], direction="right")["pane"]
        lab.rpc("pane.move", pane_id=other["pane_id"], destination={"type": "tab", "tab_id": tab, "split": "right"})
        graph = lab.rpc("session.snapshot")["snapshot"]
        moved = next(p for p in graph["panes"] if p["terminal_id"] == other["terminal_id"])
        if moved["tab_id"] != tab or moved["pane_id"] == other["pane_id"]:
            raise RuntimeError("Paneの所属先または移動後のIDが更新されていません")
        lab.rpc("pane.close", pane_id=moved["pane_id"])
        lab.rpc("tab.close", tab_id=tab)
        lab.rpc("workspace.close", workspace_id=workspace)
        lab.rpc("pane.report_agent", pane_id=pane["pane_id"], source="custom:probe",
                agent="probe", state="blocked", message="synthetic approval")
        graph = lab.rpc("session.snapshot")["snapshot"]
        if [p["terminal_id"] for p in graph["panes"]] != [pane["terminal_id"]]:
            raise RuntimeError("追加したPaneの削除後に元の端末だけが残っていません")
        if not graph["agents"] or graph["agents"][0]["agent_status"] != "blocked":
            raise RuntimeError("スナップショットからAgentのblocked状態を取得できません")
        missing = {event.replace(".", "_") for event in operations[:-1]}
        missing.add(operations[-1])
        while missing:
            try:
                message = json.loads(stream.readline(8 * 1024 * 1024))
            except TimeoutError as error:
                raise RuntimeError(f"購読イベント未着: {sorted(missing)}") from error
            missing.discard(message.get("event"))
    print("購読 → スナップショット: 追加・移動・削除と合成 blocked 状態を確認", flush=True)


def attachment_owned(lab, terminal_id):
    with lab.terminal("terminal", "attach", terminal_id) as client:
        try:
            client.see(b"already", seconds=1.5)
            return True
        except RuntimeError:
            return False


def check_return(lab, pane, identity):
    with lab.terminal() as tui:
        tui.see(b"padding")
        lab.rpc("pane.send_input", pane_id=pane["pane_id"],
                text="printf 'return_%s:%s\\n' \"$tag\" \"$$\"", keys=["enter"])
        lab.await_text(pane["pane_id"], identity.replace("proof_", "return_"))
        selected = lab.pane()
        if not selected or selected["terminal_id"] != pane["terminal_id"]:
            raise RuntimeError("TUIで再接続した端末IDが一致しません")
    print("TUIに復帰: 同じ端末ID・シェルPID・シェル内の固有値を確認", flush=True)


def verify_old_client(lab):
    # 0.9.5 bincode TerminalHello: variant 0, old version 21, 106x32, no pixel facts.
    hello = bytes((0, 21, 106, 32, 0, 0, 0))
    with socket.socket(socket.AF_UNIX) as connection:
        connection.settimeout(3)
        connection.connect(str(lab.root / "api-client.sock"))
        connection.sendall(struct.pack("<I", len(hello)) + hello)
        with connection.makefile("rb") as response:
            length, = struct.unpack("<I", response.read(4))
            if not 0 < length < 4096:
                raise RuntimeError(f"旧クライアントへの応答の長さが不正です（{length} バイト）")
            if b"older than server version 22" not in response.read(length):
                raise RuntimeError("旧プロトコルを拒否する応答がありません")
            if response.read(1):
                raise RuntimeError("旧クライアントの接続が拒否後も継続しています")
    print("旧TerminalHelloを拒否。サーバーは継続", flush=True)


def walkthrough(lab, uiterm):
    while True:
        print("隔離TUIを開きます。作業先を選び Ctrl+B の後に q を押してデタッチしてください。", flush=True)
        subprocess.run([lab.herdr], env=lab.env, cwd=lab.root, check=True)
        pane = lab.pane()
        if not pane:
            return
        for key in ("workspace_id", "tab_id", "pane_id", "terminal_id"):
            print(f"{key} = {pane[key]}")
        print("Enter で選択Paneをuitermで開きます。q で検証環境を終了します。", flush=True)
        if input().strip() == "q":
            return
        app = lab.gui(uiterm, lab.herdr, "terminal", "attach", pane["terminal_id"])
        try:
            app.wait()
        finally:
            finish(app)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--herdr", default="herdr")
    parser.add_argument("--uiterm", type=lambda path: Path(path).resolve(strict=True))
    parser.add_argument("--walkthrough", action="store_true", help="隔離TUIとuitermを手動で往復")
    parser.add_argument("--macos", action="store_true", help="キー送信と性能計測を自動実行")
    args = parser.parse_args()
    if args.walkthrough and (not args.uiterm or args.macos):
        parser.error("--walkthrough には --uiterm が必要です")
    macos = None
    if args.macos:
        if sys.platform != "darwin" or not args.uiterm:
            parser.error("--macos には macOS と --uiterm が必要です")
        import macos
    herdr_path = shutil.which(args.herdr)
    if not herdr_path or (not args.walkthrough and not shutil.which("nvim")):
        parser.error("Herdr 0.9.5 と自動検証用の Neovim を PATH に置いてください")
    herdr = str(Path(herdr_path).resolve(strict=True))
    with tempfile.TemporaryDirectory(prefix="uiterm-herdr-", dir="/tmp") as directory:
        lab = Lab(Path(directory), herdr)
        version = subprocess.check_output([herdr, "--version"], env=lab.env, text=True).strip()
        if version != "herdr 0.9.5":
            parser.error(f"検証対象は Herdr 0.9.5 です ({version})")
        server = subprocess.Popen(
            [herdr, "server"], env=lab.env, cwd=lab.root,
            stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
        )
        try:
            wait_for(lab.socket.is_socket)
            wait_for((lab.root / "api-client.sock").is_socket)
            pong = lab.rpc("ping")
            if pong.get("version") != "0.9.5" or pong.get("protocol") != 22:
                raise RuntimeError("Herdrサーバーのバージョンまたはプロトコルが一致しません")
            verify_old_client(lab)
            if args.walkthrough:
                walkthrough(lab, args.uiterm)
            else:
                verify(lab, args.uiterm, macos)
            if macos:
                macos.measure(lab, args.uiterm, lab.pane(), server.pid, wait_for, finish)
        finally:
            finish(server)


if __name__ == "__main__":
    main()
