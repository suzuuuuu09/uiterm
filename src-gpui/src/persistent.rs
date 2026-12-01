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
const RPC_TIMEOUT: Duration = Duration::from_secs(5);

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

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

    async fn connect(&self) -> Result<BufReader<UnixStream>> {
        let metadata = self.socket.symlink_metadata()?;
        if !metadata.file_type().is_socket() || metadata.uid() != unsafe { libc::geteuid() } {
            return Err("unexpected profile endpoint".into());
        }
        let expected: Value =
            serde_json::from_slice(&fs::read(self.core_state().join("core.json"))?)?;
        let mut stream =
            BufReader::new(timeout(RPC_TIMEOUT, UnixStream::connect(&self.socket)).await??);
        let hello = call(&mut stream, "hello", json!({}), RPC_TIMEOUT).await?;
        if hello["version"] != CORE_VERSION
            || expected["id"].as_str().is_none()
            || hello["core"]["id"] != expected["id"]
        {
            return Err("profile core identity or version mismatch".into());
        }
        fs::write(self.core_state().join("endpoint"), endpoint_id(&metadata))?;
        Ok(stream)
    }

    async fn start(&self) -> Result<BufReader<UnixStream>> {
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
        let mut stream = self.connect().await?;
        call(&mut stream, method, params, RPC_TIMEOUT).await
    }

    fn operation_path(&self, operation: &str) -> PathBuf {
        self.core_state().join(format!("op-{operation}"))
    }

    fn core_id(&self) -> Result<String> {
        let core: Value = serde_json::from_slice(&fs::read(self.core_state().join("core.json"))?)?;
        Ok(core["id"].as_str().ok_or("missing core ID")?.to_owned())
    }

    async fn list(&self, labels: Value) -> Result<Vec<Value>> {
        let result = self
            .rpc("terminal.list", json!({"all": true, "labels": labels}))
            .await?;
        Ok(result["terminals"]
            .as_array()
            .ok_or("invalid terminal.list response")?
            .clone())
    }

    async fn find(&self, operation: &str) -> Result<Value> {
        validate_name(operation)?;
        if fs::read_to_string(self.operation_path(operation))? != self.core_id()? {
            return Err("operation belongs to a different core generation".into());
        }
        let mut terminals = self.list(json!({LABEL: operation})).await?;
        if terminals.len() != 1 || terminals[0]["labels"][LABEL] != operation {
            return Err("terminal result unknown or no longer retained".into());
        }
        Ok(terminals.remove(0))
    }

    pub(crate) async fn resolve(
        &self,
        operation: &str,
        expected_core: Option<&str>,
    ) -> Result<(String, String)> {
        let terminal = self.find(operation).await?;
        let core = self.core_id()?;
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
            if name.starts_with(b"hc.holder.") && name.ends_with(b".sock") {
                holders.push(entry.path());
            }
        }
        Ok(holders)
    }

    fn holder_record(&self, path: &Path) -> PathBuf {
        self.core_state()
            .join(path.file_name().expect("holder socket filename"))
    }

    async fn reap_holders(&self) -> Result<bool> {
        let mut clear = true;
        for path in self.holder_endpoints()? {
            let metadata = path.symlink_metadata()?;
            if metadata.file_type().is_socket()
                && fs::read_to_string(self.holder_record(&path))
                    .ok()
                    .as_deref()
                    == Some(&endpoint_id(&metadata))
                && matches!(UnixStream::connect(&path).await, Err(err) if err.kind() == io::ErrorKind::ConnectionRefused)
            {
                fs::remove_file(path)?;
            } else {
                clear = false;
            }
        }
        Ok(clear)
    }

    async fn record_holder_endpoints(&self) -> Result<()> {
        for path in self.holder_endpoints()? {
            let metadata = path.symlink_metadata()?;
            if metadata.file_type().is_socket()
                && metadata.uid() == unsafe { libc::geteuid() }
                && timeout(RPC_TIMEOUT, UnixStream::connect(&path))
                    .await?
                    .is_ok()
            {
                fs::write(self.holder_record(&path), endpoint_id(&metadata))?;
            }
        }
        Ok(())
    }

    async fn create(&self, operation: &str, argv: &[String]) -> Result<Value> {
        validate_name(operation)?;
        let mut stream = self.start().await?;
        let generation = self.core_id()?;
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
        let mut params = run_params(&mut options);
        params["labels"] = json!({LABEL: operation});
        params["keep"] = json!(false);
        let result = call(&mut stream, "terminal.run", params, RPC_TIMEOUT)
            .await
            .map_err(|error| format!("run {operation} unconfirmed ({error}); inspect it before creating another terminal"))?;
        if let Err(error) = self.record_holder_endpoints().await {
            eprintln!("uiterm: could not record holder endpoints: {error}");
        }
        Ok(result)
    }

    async fn stop(&self) -> Result<Value> {
        let mut stream = self.connect().await?;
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
    stream: &mut BufReader<UnixStream>,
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
                .pointer("/error/data/code")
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

pub async fn command(args: &[String]) -> Result<Value> {
    let [name, verb, args @ ..] = args else {
        return Err(
            "session PROFILE {start|run NAME [ARGV…]|list|inspect NAME|kill NAME|status|stop}"
                .into(),
        );
    };
    let profile = Profile::open(name)?;
    match (verb.as_str(), args) {
        ("run", [operation, argv @ ..]) => profile.create(operation, argv).await,
        ("inspect", [operation]) => profile.find(operation).await,
        ("list", []) => Ok(json!(profile.list(json!({})).await?)),
        ("start", []) => {
            let mut stream = profile.start().await?;
            call(&mut stream, "server.status", json!({}), RPC_TIMEOUT).await
        }
        ("status", []) => profile.rpc("server.status", json!({})).await,
        ("kill", [operation]) => {
            let terminal = profile.find(operation).await?;
            let mut stream = profile.connect().await?;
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
        ("stop", []) => profile.stop().await,
        _ => Err("invalid session command".into()),
    }
}
