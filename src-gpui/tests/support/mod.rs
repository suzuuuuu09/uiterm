use serde_json::{Value, json};
use std::io;
use std::path::Path;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;

pub async fn private_core_rpc(path: &Path, method: &str, params: Value) -> io::Result<Value> {
    tokio::time::timeout(Duration::from_secs(2), async {
        let mut socket = UnixStream::connect(path).await?;
        let request = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
        socket.write_all(format!("{request}\n").as_bytes()).await?;

        let mut reply = String::new();
        BufReader::new(socket)
            .take(64 * 1024)
            .read_line(&mut reply)
            .await?;
        if !reply.ends_with('\n') {
            return Err(io::Error::other(format!("{method}: incomplete reply")));
        }
        let response: Value = serde_json::from_str(&reply)?;
        response
            .get("result")
            .cloned()
            .ok_or_else(|| io::Error::other(format!("{method}: {response}")))
    })
    .await?
}

pub async fn private_core_pid(path: &Path) -> i32 {
    let status = private_core_rpc(path, "server.status", json!({}))
        .await
        .unwrap();
    i32::try_from(status["pid"].as_u64().unwrap()).unwrap()
}
