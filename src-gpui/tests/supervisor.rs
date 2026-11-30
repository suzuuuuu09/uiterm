mod support;

use serde_json::{Value, json};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::time::Duration;
use support::{private_core_pid, private_core_rpc};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio::process::{Child, Command};
use tokio::time::{sleep, timeout};

struct TestDirectory(PathBuf);

impl TestDirectory {
    fn create() -> Self {
        let mut template = *b"/tmp/uiterm-start-test.XXXXXXXX\0";
        let path = unsafe { libc::mkdtemp(template.as_mut_ptr().cast()) };
        assert!(!path.is_null());
        Self(PathBuf::from(
            std::str::from_utf8(&template[..template.len() - 1]).unwrap(),
        ))
    }
}

impl Drop for TestDirectory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn supervisor() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_uiterm"));
    command
        .arg("--uiterm-core-supervisor")
        .process_group(0)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped());
    command
}

async fn ready(child: &mut Child) -> Value {
    let mut reply = String::new();
    timeout(
        Duration::from_secs(12),
        BufReader::new(child.stdout.take().unwrap())
            .take(4096)
            .read_line(&mut reply),
    )
    .await
    .unwrap()
    .unwrap();
    serde_json::from_str(&reply).unwrap()
}

async fn wait_for_exit(child: &mut Child, limit: Duration) -> ExitStatus {
    match timeout(limit, child.wait()).await {
        Ok(status) => status.expect("wait for supervisor"),
        Err(_) => {
            // The child is still owned and unreaped, and was started in its own group.
            if let Some(pid) = child.id() {
                let group = i32::try_from(pid).unwrap();
                assert!(group > 0);
                unsafe { libc::kill(-group, libc::SIGKILL) };
            }
            let _ = timeout(Duration::from_secs(2), child.wait()).await;
            panic!("supervisor should exit before the deadline");
        }
    }
}

async fn ready_socket(child: &mut Child) -> PathBuf {
    let reply = ready(child).await;
    let (socket, _session): (PathBuf, String) =
        serde_json::from_value(reply["Ok"].clone()).expect("supervisor should report a socket");
    socket
}

fn positive_pid(value: &Value) -> i32 {
    let pid = i32::try_from(value.as_i64().expect("expected a PID")).unwrap();
    assert!(pid > 0, "expected a positive PID, got {pid}");
    pid
}

async fn crash_and_wait_for_replacement(socket: &Path, pid: i32, terminal: &Value) -> i32 {
    // The PID comes from the core on this test supervisor's private socket.
    assert_eq!(unsafe { libc::kill(pid, libc::SIGKILL) }, 0);
    let replacement = timeout(Duration::from_secs(8), async {
        loop {
            if let Ok(status) = private_core_rpc(socket, "server.status", json!({})).await
                && positive_pid(&status["pid"]) != pid
            {
                return positive_pid(&status["pid"]);
            }
            sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("supervisor should restart the core");
    let list = private_core_rpc(socket, "terminal.list", json!({"all": false}))
        .await
        .unwrap();
    assert!(
        list["terminals"].as_array().unwrap().iter().any(|entry| {
            entry["address"] == terminal["address"] && entry["pid"] == terminal["pid"]
        }),
        "the same PTY should survive core recovery"
    );
    replacement
}

#[tokio::test]
async fn supervisor_starts_with_sigchld_blocked_by_parent() {
    let directory = TestDirectory::create();
    let wrapper = directory.0.join("delayed-core");
    // Close stdout before delaying exit so the pipe cannot wake the reaper at exit.
    std::fs::write(
        &wrapper,
        r#"#!/usr/bin/env python3
import os
import signal
import subprocess
import sys
import time

core = os.environ["UITERM_TEST_REAL_CORE"]
if sys.argv[1:] == ["--version"]:
    if signal.SIGCHLD in signal.pthread_sigmask(signal.SIG_BLOCK, []):
        sys.exit("SIGCHLD is blocked on the version-check child")
    subprocess.run([core, "--version"], check=True)
    os.close(1)
    time.sleep(0.25)
else:
    os.execv(core, [core, *sys.argv[1:]])
"#,
    )
    .unwrap();
    std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o700)).unwrap();

    let mut command = supervisor();
    command
        .env(
            "UITERM_TEST_REAL_CORE",
            std::env::var_os("HERDR_CORE_BIN").unwrap(),
        )
        .env("HERDR_CORE_BIN", &wrapper);
    // Reproduce a supervisor launched on a GPUI background thread with SIGCHLD blocked.
    unsafe {
        command.pre_exec(|| {
            let mut mask = std::mem::zeroed();
            if libc::sigemptyset(&mut mask) == -1
                || libc::sigaddset(&mut mask, libc::SIGCHLD) == -1
                || libc::sigprocmask(libc::SIG_BLOCK, &mask, std::ptr::null_mut()) == -1
            {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut child = command.spawn().unwrap();
    let startup = timeout(Duration::from_secs(3), ready(&mut child)).await;
    drop(child.stdin.take());
    let status = wait_for_exit(&mut child, Duration::from_secs(16)).await;
    let reply = startup.expect("supervisor should start before the version-check timeout");
    let (socket, _session): (PathBuf, String) = serde_json::from_value(reply["Ok"].clone())
        .unwrap_or_else(|_| {
            panic!("supervisor should report a socket with SIGCHLD unblocked: {reply}")
        });
    assert!(status.success());
    assert!(!socket.parent().unwrap().exists());
}

#[tokio::test]
async fn rejects_wrong_core_before_serving() {
    let directory = TestDirectory::create();
    let executable = directory.0.join("fake-core");
    let report = directory.0.join("serve-attempt");
    std::fs::write(
        &executable,
        "#!/bin/sh\nif [ \"$1\" = --version ]; then\n  echo hc 0.0.0\n  exit 0\nfi\n: > \"$UITERM_TEST_START_REPORT\"\nexit 1\n",
    )
    .unwrap();
    std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();

    let mut child = supervisor()
        .env("HERDR_CORE_BIN", &executable)
        .env("UITERM_TEST_START_REPORT", &report)
        .spawn()
        .unwrap();
    let reply = ready(&mut child).await;
    assert_eq!(reply["Err"]["code"], "core_version_mismatch");
    assert!(!report.exists(), "incompatible core must never serve");
    assert!(
        !wait_for_exit(&mut child, Duration::from_secs(3))
            .await
            .success()
    );
}

#[tokio::test]
async fn gui_pipe_eof_cleans_up_after_core_crash_and_leaves_other_instance_running() {
    let mut gui = supervisor().spawn().unwrap();
    let socket = ready_socket(&mut gui).await;
    let mut other = supervisor().spawn().unwrap();
    let other_socket = ready_socket(&mut other).await;
    assert_ne!(socket, other_socket);
    let other_pid = private_core_pid(&other_socket).await;

    let terminal = private_core_rpc(
        &socket,
        "terminal.run",
        json!({"argv": ["/bin/sh", "-c", "read -r line"]}),
    )
    .await
    .unwrap();
    let status = private_core_rpc(&socket, "server.status", json!({}))
        .await
        .unwrap();
    let core_pid = positive_pid(&status["pid"]);
    let holder_pid = positive_pid(&status["holder"]["pid"]);
    let shell_pid = positive_pid(&terminal["pid"]);

    let second_core_pid = crash_and_wait_for_replacement(&socket, core_pid, &terminal).await;
    let third_core_pid = crash_and_wait_for_replacement(&socket, second_core_pid, &terminal).await;

    drop(gui.stdin.take());
    assert!(
        wait_for_exit(&mut gui, Duration::from_secs(16))
            .await
            .success()
    );
    assert!(!socket.parent().unwrap().exists());
    timeout(Duration::from_secs(3), async {
        for pid in [
            core_pid,
            second_core_pid,
            third_core_pid,
            holder_pid,
            shell_pid,
        ] {
            while unsafe { libc::kill(pid, 0) } == 0 {
                sleep(Duration::from_millis(25)).await;
            }
            assert_eq!(
                std::io::Error::last_os_error().raw_os_error(),
                Some(libc::ESRCH)
            );
        }
    })
    .await
    .unwrap();
    assert_eq!(private_core_pid(&other_socket).await, other_pid);

    drop(other.stdin.take());
    assert!(
        wait_for_exit(&mut other, Duration::from_secs(16))
            .await
            .success()
    );
    assert!(!other_socket.parent().unwrap().exists());
}

#[tokio::test]
async fn core_exiting_during_start_releases_private_state() {
    let directory = TestDirectory::create();
    let executable = directory.0.join("fake-core");
    let report = directory.0.join("socket-path");
    std::fs::write(
        &executable,
        "#!/bin/sh\nif [ \"$1\" = --version ]; then\n  echo hc 0.1.22\n  exit 0\nfi\nprintf '%s' \"$HC_SOCKET\" > \"$UITERM_TEST_START_REPORT\"\nexit 1\n",
    )
    .unwrap();
    std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();

    let mut child = supervisor()
        .env("HERDR_CORE_BIN", &executable)
        .env("UITERM_TEST_START_REPORT", &report)
        .spawn()
        .unwrap();
    let reply = ready(&mut child).await;
    let socket = PathBuf::from(std::fs::read_to_string(&report).unwrap());

    assert_eq!(reply["Err"]["code"], "core_start_failed");
    assert!(
        !wait_for_exit(&mut child, Duration::from_secs(3))
            .await
            .success()
    );
    assert!(!socket.parent().unwrap().exists());
}
