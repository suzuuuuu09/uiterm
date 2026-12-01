//! Opt-in local session PoC. The core and its holder own the running PTYs.

use crate::herdr::{CORE_VERSION, HerdrStartOptions, process::resolve_herdr_core_bin, run_params};
use serde_json::{Value, json};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::process::Command;
use tokio::time::{sleep, timeout};

const LABEL: &str = "uiterm_operation";
const IUTF8_WRAPPED: &str = "uiterm_iutf8_wrapped";
const RPC_TIMEOUT: Duration = Duration::from_secs(5);

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;
type ControlStream = BufReader<UnixStream>;

#[derive(Clone, Debug)]
pub struct Selection {
    pub profile: String,
    pub operation: String,
}

pub(crate) struct Profile {
    root: PathBuf,
    pub(crate) socket: PathBuf,
    _lock: File,
}

fn validate_name(name: &str) -> Result<()> {
    if name.is_empty()
        || name.len() > 32
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err("use 1–32 ASCII letters, digits, hyphens or underscores".into());
    }
    Ok(())
}

fn private_dir(path: &Path) -> Result<()> {
    match fs::DirBuilder::new().mode(0o700).create(path) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error.into()),
    }
    let metadata = path.symlink_metadata()?;
    if !metadata.is_dir()
        || metadata.uid() != unsafe { libc::geteuid() }
        || metadata.mode() & 0o777 != 0o700
    {
        return Err("profile directory must be owned by the current user with mode 0700".into());
    }
    Ok(())
}

fn endpoint_id(metadata: &fs::Metadata) -> String {
    format!(
        "{}:{}:{}:{}",
        metadata.dev(),
        metadata.ino(),
        metadata.ctime(),
        metadata.ctime_nsec()
    )
}

fn socket_metadata(path: &Path) -> io::Result<Option<fs::Metadata>> {
    match path.symlink_metadata() {
        Ok(metadata) => Ok(Some(metadata)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn lock(path: &Path) -> Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err("invalid profile lock".into());
    }
    file.try_lock()?;
    Ok(file)
}

impl Profile {
    pub(crate) fn open(name: &str) -> Result<Self> {
        validate_name(name)?;
        let base = PathBuf::from(format!("/tmp/uiterm-poc-{}", unsafe { libc::geteuid() }));
        private_dir(&base)?;
        let root = base.join(name);
        private_dir(&root)?;
        // On case-insensitive volumes, a successful lookup may name another profile.
        let mut exact_name = false;
        for entry in fs::read_dir(&base)? {
            if entry?.file_name() == name {
                exact_name = true;
                break;
            }
        }
        if !exact_name {
            return Err("profile name case mismatch".into());
        }
        let held = lock(&root.join("lock")).map_err(|error| format!("profile lock: {error}"))?;
        let socket = root.join("hc.sock");
        Ok(Self {
            root,
            socket,
            _lock: held,
        })
    }

    pub(crate) fn lock_viewer(&self, operation: &str) -> Result<File> {
        validate_name(operation)?;
        lock(&self.root.join(format!("view-{operation}")))
            .map_err(|error| format!("terminal viewer lock: {error}").into())
    }

    fn core_state(&self) -> PathBuf {
        self.root.join("st/herdr-core/uiterm")
    }

    async fn connect(&self) -> Result<(ControlStream, String)> {
        let metadata = self.socket.symlink_metadata()?;
        if !metadata.file_type().is_socket() || metadata.uid() != unsafe { libc::geteuid() } {
            return Err("unexpected profile endpoint".into());
        }
        let generation = self.core_id()?;
        let mut stream =
            BufReader::new(timeout(RPC_TIMEOUT, UnixStream::connect(&self.socket)).await??);
        let hello = call(&mut stream, "hello", json!({}), RPC_TIMEOUT).await?;
        if hello["version"] != CORE_VERSION || hello["core"]["id"] != generation {
            return Err("profile core identity or version mismatch".into());
        }
        fs::write(self.core_state().join("endpoint"), endpoint_id(&metadata))?;
        Ok((stream, generation))
    }

    async fn start(&self) -> Result<(ControlStream, String)> {
        match self.socket.symlink_metadata() {
            Ok(metadata) => {
                if !metadata.file_type().is_socket() || metadata.uid() != unsafe { libc::geteuid() }
                {
                    return Err("unexpected profile endpoint".into());
                }
                match timeout(RPC_TIMEOUT, UnixStream::connect(&self.socket)).await? {
                    Ok(probe) => {
                        drop(probe);
                        return self.connect().await;
                    }
                    Err(error) if error.kind() == io::ErrorKind::ConnectionRefused => {
                        let recorded = fs::read_to_string(self.core_state().join("endpoint"))?;
                        if recorded != endpoint_id(&metadata) {
                            return Err("refusing to replace an unrecognized endpoint".into());
                        }
                        // The core takes its own lock and removes its stale socket.
                    }
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    Err(error) => return Err(error.into()),
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }

        // The pinned core scans matching holder paths before it opens its listener.
        for path in self.holder_endpoints()? {
            if let Some(metadata) = socket_metadata(&path)?
                && !self.owns_holder_endpoint(&path, &metadata)
            {
                return Err(format!("unrecognized holder endpoint: {}", path.display()).into());
            }
        }

        let binary = resolve_herdr_core_bin()?;
        let version = timeout(
            RPC_TIMEOUT,
            Command::new(&binary)
                .arg("--version")
                .kill_on_drop(true)
                .output(),
        )
        .await??;
        if !version.status.success() || version.stdout != format!("hc {CORE_VERSION}\n").as_bytes()
        {
            return Err("unexpected herdr-core executable version".into());
        }
        let mut command = Command::new(binary);
        for (key, _) in std::env::vars_os() {
            if key.as_encoded_bytes().starts_with(b"HC_") {
                command.env_remove(key);
            }
        }
        let status = timeout(
            Duration::from_secs(35),
            command
                .args(["server", "start"])
                .env("HC_SESSION", "uiterm")
                .env("HC_SOCKET", &self.socket)
                .env("XDG_STATE_HOME", self.root.join("st"))
                .env("XDG_CONFIG_HOME", self.root.join("cf"))
                .env("XDG_RUNTIME_DIR", self.root.join("rt"))
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .kill_on_drop(true)
                .status(),
        )
        .await??;
        if !status.success() {
            return Err("herdr-core startup failed".into());
        }
        self.connect().await
    }

    async fn rpc(&self, method: &str, params: Value) -> Result<Value> {
        let (mut stream, _) = self.connect().await?;
        call(&mut stream, method, params, RPC_TIMEOUT).await
    }

    fn operation_path(&self, operation: &str) -> PathBuf {
        self.core_state().join(format!("op-{operation}"))
    }

    fn core_id(&self) -> Result<String> {
        let core: Value = serde_json::from_slice(&fs::read(self.core_state().join("core.json"))?)?;
        Ok(core["id"].as_str().ok_or("missing core ID")?.to_owned())
    }

    async fn list(stream: &mut ControlStream, labels: Value) -> Result<Vec<Value>> {
        let mut result = call(
            stream,
            "terminal.list",
            json!({"all": true, "labels": labels}),
            RPC_TIMEOUT,
        )
        .await?;
        let Value::Array(terminals) = result["terminals"].take() else {
            return Err("invalid terminal.list response".into());
        };
        Ok(terminals)
    }

    async fn find(&self, operation: &str) -> Result<(Value, ControlStream, String)> {
        validate_name(operation)?;
        let (mut stream, generation) = self.connect().await?;
        if fs::read_to_string(self.operation_path(operation))? != generation {
            return Err("operation belongs to a different core generation".into());
        }
        let mut terminals = Self::list(&mut stream, json!({LABEL: operation})).await?;
        if terminals.len() != 1 || terminals[0]["labels"][LABEL] != operation {
            return Err("terminal result unknown or no longer retained".into());
        }
        Ok((terminals.remove(0), stream, generation))
    }

    pub(crate) async fn resolve(
        &self,
        operation: &str,
        expected_core: Option<&str>,
    ) -> Result<(String, String)> {
        let (terminal, _, core) = self.find(operation).await?;
        if expected_core.is_some_and(|expected| expected != core) {
            return Err("core generation changed".into());
        }
        if terminal["state"] != "live" || terminal["pid"].as_u64().is_none() {
            return Err("terminal is finished or its start is unconfirmed".into());
        }
        Ok((core, address(&terminal)?.to_owned()))
    }

    fn holder_endpoints(&self) -> Result<Vec<PathBuf>> {
        let mut holders = Vec::new();
        for entry in fs::read_dir(&self.root)? {
            let entry = entry?;
            let name = entry.file_name();
            let name = name.as_encoded_bytes();
            if name == b"hc.holder.sock"
                || (name.starts_with(b"hc.holder.") && name.ends_with(b".sock"))
            {
                holders.push(entry.path());
            }
        }
        Ok(holders)
    }

    fn holder_record(&self, path: &Path) -> PathBuf {
        let mut record = std::ffi::OsString::from("verified-");
        record.push(path.file_name().expect("holder socket filename"));
        self.core_state().join(record)
    }

    fn owns_holder_endpoint(&self, path: &Path, metadata: &fs::Metadata) -> bool {
        metadata.file_type().is_socket()
            && fs::read_to_string(self.holder_record(path)).ok().as_deref()
                == Some(&endpoint_id(metadata))
    }

    async fn reap_holders(&self) -> Result<bool> {
        let mut clear = true;
        for path in self.holder_endpoints()? {
            let Some(metadata) = socket_metadata(&path)? else {
                continue;
            };
            if !self.owns_holder_endpoint(&path, &metadata) {
                clear = false;
                continue;
            }
            match UnixStream::connect(&path).await {
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) if error.kind() == io::ErrorKind::ConnectionRefused => {
                    if let Some(current) = socket_metadata(&path)? {
                        if endpoint_id(&current) != endpoint_id(&metadata) {
                            clear = false;
                        } else if let Err(error) = fs::remove_file(&path)
                            && error.kind() != io::ErrorKind::NotFound
                        {
                            return Err(error.into());
                        }
                    }
                }
                _ => clear = false,
            }
        }
        Ok(clear)
    }

    async fn record_holder_endpoints(&self, status: &Value) -> Result<()> {
        let holders = status["holders"]
            .as_array()
            .ok_or("missing core holder list")?;
        for path in self.holder_endpoints()? {
            let Some(metadata) = socket_metadata(&path)? else {
                continue;
            };
            if !metadata.file_type().is_socket() || metadata.uid() != unsafe { libc::geteuid() } {
                continue;
            }
            let Ok(peer) = timeout(RPC_TIMEOUT, UnixStream::connect(&path)).await? else {
                continue;
            };
            let credentials = peer.peer_cred()?;
            if credentials.uid() == metadata.uid()
                && let Some(pid) = credentials.pid().and_then(|pid| u32::try_from(pid).ok())
                && holders.iter().any(|holder| holder["pid"] == pid)
            {
                fs::write(self.holder_record(&path), endpoint_id(&metadata))?;
            }
        }
        Ok(())
    }

    async fn create(&self, operation: &str, argv: &[String]) -> Result<Value> {
        validate_name(operation)?;
        let (mut stream, generation) = self.start().await?;
        let mut record = OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(self.operation_path(operation))
            .map_err(|error| format!("reserve operation {operation}: {error}"))?;
        record.write_all(generation.as_bytes())?;
        // Preserve the reservation even if the run reply never reaches us.
        record.sync_all()?;

        let mut options = HerdrStartOptions::default();
        if !argv.is_empty() {
            options.argv = Some(argv.to_vec());
            options.env = crate::os::build_child_shell_env(argv.first().map(String::as_str));
        }
        options.cwd = Some(
            std::env::current_dir()?
                .to_str()
                .ok_or("non-UTF-8 cwd")?
                .to_owned(),
        );
        let argc = options.argv.as_ref().map_or(0, Vec::len);
        let mut params = run_params(&mut options);
        let wrapped = params["argv"]
            .as_array()
            .is_some_and(|argv| argv.len() == argc + 3);
        params["labels"] =
            json!({LABEL: operation, IUTF8_WRAPPED: if wrapped { "yes" } else { "no" }});
        params["keep"] = json!(false);
        let result = call(&mut stream, "terminal.run", params, RPC_TIMEOUT)
            .await
            .map_err(|error| format!("run {operation} unconfirmed ({error}); inspect it before creating another terminal"))?;
        let recorded = async {
            let status = call(&mut stream, "server.status", json!({}), RPC_TIMEOUT).await?;
            self.record_holder_endpoints(&status).await
        };
        if let Err(error) = recorded.await {
            eprintln!("uiterm: could not record holder endpoints: {error}");
        }
        Ok(result)
    }

    async fn kill(&self, operation: &str) -> Result<Value> {
        let (terminal, mut stream, _) = self.find(operation).await?;
        let terminal = call(
            &mut stream,
            "terminal.kill",
            json!({"terminal": address(&terminal)?}),
            Duration::from_secs(15),
        )
        .await?;
        if terminal["state"] != "finished" {
            return Err("terminal stop unconfirmed".into());
        }
        Ok(terminal)
    }

    async fn stop(&self) -> Result<Value> {
        let (mut stream, _) = self.connect().await.map_err(|error| {
            format!("cannot connect to profile core; preserved profile state ({error})")
        })?;
        // A run can lose its reply before the holder's ownership is recorded.
        let status = call(&mut stream, "server.status", json!({}), RPC_TIMEOUT)
            .await
            .map_err(|error| {
                format!(
                    "holder ownership unconfirmed before stop; preserved profile state ({error})"
                )
            })?;
        if let Err(error) = self.record_holder_endpoints(&status).await {
            eprintln!("uiterm: could not record holder endpoints: {error}");
        }
        let limit = Duration::from_secs(25);
        let result = call(&mut stream, "server.stop", json!({}), limit).await?;
        if result["stopped"] != true {
            return Err("core did not confirm stop".into());
        }
        if timeout(limit, stream.read_u8())
            .await?
            .err()
            .map(|e| e.kind())
            != Some(io::ErrorKind::UnexpectedEof)
        {
            return Err("core did not close the stop connection".into());
        }

        // Wait for the core's lock and the holder endpoints before removing its state.
        let state = self.core_state();
        let core_lock = timeout(RPC_TIMEOUT, async {
            loop {
                let file = File::open(state.join("core.lock"))?;
                if file.try_lock().is_ok() && !self.socket.exists() && self.reap_holders().await? {
                    return Ok::<_, Box<dyn std::error::Error + Send + Sync>>(file);
                }
                drop(file);
                sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .map_err(|_| "core or holder cleanup unconfirmed; preserved profile state")??;
        fs::remove_dir_all(self.root.join("st"))?;
        drop(core_lock);
        Ok(result)
    }
}

async fn call(
    stream: &mut ControlStream,
    method: &str,
    params: Value,
    limit: Duration,
) -> Result<Value> {
    timeout(limit, async {
        let mut request = serde_json::to_vec(&json!({
            "jsonrpc": "2.0", "id": 1, "method": method, "params": params,
        }))?;
        request.push(b'\n');
        stream.write_all(&request).await?;
        let mut reply = String::new();
        stream.take(4 * 1024 * 1024).read_line(&mut reply).await?;
        if !reply.ends_with('\n') {
            return Err("incomplete control reply".into());
        }
        let reply: Value = serde_json::from_str(&reply)?;
        if reply["id"] != 1 {
            return Err("unexpected control reply ID".into());
        }
        reply.get("result").cloned().ok_or_else(|| {
            let code = reply
                .pointer("/error/data/kind")
                .and_then(Value::as_str)
                .unwrap_or("rpc_error");
            format!("{method}: {code}").into()
        })
    })
    .await?
}

fn address(terminal: &Value) -> Result<&str> {
    terminal["address"]
        .as_str()
        .filter(|address| {
            address.starts_with('t') && address.bytes().all(|b| b.is_ascii_alphanumeric())
        })
        .ok_or_else(|| "invalid local terminal address".into())
}

fn public_terminal(mut terminal: Value) -> Value {
    let wrapped = terminal
        .get_mut("labels")
        .and_then(Value::as_object_mut)
        .and_then(|labels| labels.remove(IUTF8_WRAPPED));
    if let Some(argv) = terminal.get_mut("argv").and_then(Value::as_array_mut)
        && let [executable, flag, separator, _, ..] = argv.as_slice()
        && flag == crate::os::PTY_IUTF8_INIT_FLAG
        && separator == "--"
    {
        let inserted = match wrapped {
            Some(wrapped) => wrapped == "yes",
            None => std::env::current_exe().ok().is_some_and(|path| {
                executable
                    .as_str()
                    .is_some_and(|argv0| path == Path::new(argv0))
            }),
        };
        if inserted {
            argv.drain(..3);
        }
    }
    terminal
}

pub async fn command(args: &[String]) -> Result<Value> {
    let [name, verb, args @ ..] = args else {
        return Err(
            "session PROFILE {start|run NAME [ARGV…]|list|inspect NAME|kill NAME|status|stop}"
                .into(),
        );
    };
    let profile = Profile::open(name)?;
    match (verb.as_str(), args) {
        ("run", [operation, argv @ ..]) => {
            profile.create(operation, argv).await.map(public_terminal)
        }
        ("inspect", [operation]) => {
            let (terminal, _, _) = profile.find(operation).await?;
            Ok(public_terminal(terminal))
        }
        ("list", []) => {
            let (mut stream, _) = profile.connect().await?;
            let terminals = Profile::list(&mut stream, json!({})).await?;
            Ok(Value::Array(
                terminals.into_iter().map(public_terminal).collect(),
            ))
        }
        ("start", []) => {
            let (mut stream, _) = profile.start().await?;
            call(&mut stream, "server.status", json!({}), RPC_TIMEOUT).await
        }
        ("status", []) => profile.rpc("server.status", json!({})).await,
        ("kill", [operation]) => profile.kill(operation).await.map(public_terminal),
        ("stop", []) => profile.stop().await,
        _ => Err("invalid session command".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_argv_only_strips_an_inserted_wrapper() {
        let argv = json!(["/bin/echo", crate::os::PTY_IUTF8_INIT_FLAG, "--", "hello"]);
        let terminal = public_terminal(json!({"argv": argv, "labels": {IUTF8_WRAPPED: "no"}}));
        assert_eq!(terminal["argv"], argv);
        assert!(terminal["labels"].get(IUTF8_WRAPPED).is_none());

        let terminal = public_terminal(json!({"argv": argv, "labels": {IUTF8_WRAPPED: "yes"}}));
        assert_eq!(terminal["argv"], json!(["hello"]));
    }

    #[tokio::test]
    async fn terminal_lookup_and_kill_use_one_connection() {
        let directory = crate::herdr::DirCleanupGuard::create("kill-rpc").unwrap();
        let root = directory.path().to_owned();
        let profile = Profile {
            socket: root.join("hc.sock"),
            _lock: lock(&root.join("lock")).unwrap(),
            root,
        };
        fs::create_dir_all(profile.core_state()).unwrap();
        fs::write(
            profile.core_state().join("core.json"),
            r#"{"id":"test-core"}"#,
        )
        .unwrap();
        fs::write(profile.operation_path("alpha"), "test-core").unwrap();
        let listener = tokio::net::UnixListener::bind(&profile.socket).unwrap();
        let core = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            drop(listener);
            let mut stream = BufReader::new(stream);
            for (method, result) in [
                (
                    "hello",
                    json!({"version": CORE_VERSION, "core": {"id": "test-core"}}),
                ),
                (
                    "terminal.list",
                    json!({"terminals": [{"address": "t1", "labels": {LABEL: "alpha"}}]}),
                ),
                (
                    "terminal.kill",
                    json!({"state": "finished", "address": "t1"}),
                ),
            ] {
                let mut request = String::new();
                stream.read_line(&mut request).await.unwrap();
                let request: Value = serde_json::from_str(&request).unwrap();
                assert_eq!(request["method"], method);
                if method == "terminal.kill" {
                    assert_eq!(request["params"]["terminal"], "t1");
                }
                let reply = json!({"jsonrpc": "2.0", "id": request["id"], "result": result});
                stream
                    .write_all(format!("{reply}\n").as_bytes())
                    .await
                    .unwrap();
            }
        });
        assert_eq!(profile.kill("alpha").await.unwrap()["state"], "finished");
        core.await.unwrap();
    }

    #[tokio::test]
    async fn control_rpc_reports_the_core_error_kind() {
        let (client, server) = UnixStream::pair().unwrap();
        let reply = tokio::spawn(async move {
            let mut server = BufReader::new(server);
            let mut request = String::new();
            server.read_line(&mut request).await.unwrap();
            server
                .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"error\":{\"code\":-32000,\"message\":\"core busy\",\"data\":{\"kind\":\"unavailable\"}}}\n")
                .await
                .unwrap();
        });
        let error = call(
            &mut BufReader::new(client),
            "server.stop",
            json!({}),
            RPC_TIMEOUT,
        )
        .await
        .unwrap_err();
        reply.await.unwrap();
        assert_eq!(error.to_string(), "server.stop: unavailable");
    }
}
