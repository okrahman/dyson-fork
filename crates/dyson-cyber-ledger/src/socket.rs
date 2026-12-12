//! The board's Unix socket for the local MCP bridge (the storage is the
//! ledger; agents see "board").
//!
//! Newline-delimited JSON, one request per line:
//!
//! ```text
//! {"id": <any>, "cap": "<token>", "op": "<tool name>" | "tools", "args": {...}}
//! → {"id": ..., "ok": true, "result": ...}
//! → {"id": ..., "ok": false, "error": {"code": <http-like int>, "message": "..."}}
//! ```
//!
//! `op: "tools"` answers the MCP tool schemas for that capability. Only the
//! tool set is reachable: there is no operator-only operation here. An
//! unknown or expired capability gets 401 with no detail. A line over
//! 32 KiB gets 413 and the connection is closed; an idle connection is
//! closed after the configured timeout. The socket file is mode 0600.

use std::future::Future;
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};

use crate::capability::Capabilities;
use crate::toolset::{ToolError, ToolSet, tool_schemas};

/// Longest request line, newline included.
pub const MAX_LINE: usize = 32 * 1024;

#[derive(Debug, Clone, Copy)]
pub struct SocketOptions {
    /// Close a connection that sends nothing for this long.
    pub idle_timeout: Duration,
    /// Answer 503 if a tool call takes longer (the bridge's MCP client
    /// gives up after 5 s). The call itself finishes in the background,
    /// so a retry with the same idempotency key returns its event.
    pub answer_within: Duration,
}

impl Default for SocketOptions {
    fn default() -> Self {
        Self {
            idle_timeout: Duration::from_secs(300),
            answer_within: Duration::from_secs(3),
        }
    }
}

/// Bind `path` (replacing a stale socket file) with mode 0600.
pub fn bind(path: &Path) -> std::io::Result<UnixListener> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_socket() => std::fs::remove_file(path)?,
        Ok(_) => {
            return Err(std::io::Error::new(
                std::io::ErrorKind::AlreadyExists,
                "the socket path exists and is not a socket",
            ));
        }
        Err(_) => {}
    }
    let listener = UnixListener::bind(path)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    Ok(listener)
}

/// Serve connections until `shutdown` resolves.
pub async fn serve(
    listener: UnixListener,
    tools: Arc<ToolSet>,
    capabilities: Arc<Capabilities>,
    options: SocketOptions,
    shutdown: impl Future<Output = ()>,
) {
    tokio::pin!(shutdown);
    loop {
        tokio::select! {
            () = &mut shutdown => return,
            accepted = listener.accept() => {
                let Ok((stream, _)) = accepted else { continue };
                let tools = tools.clone();
                let capabilities = capabilities.clone();
                tokio::spawn(async move {
                    connection(stream, tools, capabilities, options).await;
                });
            }
        }
    }
}

fn failure(id: Value, error: ToolError) -> Value {
    json!({"id": id, "ok": false, "error": error})
}

async fn connection(
    stream: UnixStream,
    tools: Arc<ToolSet>,
    capabilities: Arc<Capabilities>,
    options: SocketOptions,
) {
    let (read, mut write) = stream.into_split();
    let mut reader = BufReader::new(read);
    loop {
        let mut line = Vec::new();
        let read = tokio::time::timeout(
            options.idle_timeout,
            (&mut reader)
                .take(MAX_LINE as u64 + 1)
                .read_until(b'\n', &mut line),
        )
        .await;
        let Ok(Ok(count)) = read else { return };
        if count == 0 {
            return;
        }
        if line.len() > MAX_LINE {
            let response = failure(Value::Null, ToolError::new(413, "Request line over 32 KiB"));
            let _ = send(&mut write, &response).await;
            return;
        }
        let response = respond(&line, &tools, &capabilities, options.answer_within).await;
        if send(&mut write, &response).await.is_err() {
            return;
        }
    }
}

async fn send(
    write: &mut tokio::net::unix::OwnedWriteHalf,
    response: &Value,
) -> std::io::Result<()> {
    let mut bytes = serde_json::to_vec(response).unwrap_or_default();
    bytes.push(b'\n');
    write.write_all(&bytes).await?;
    write.flush().await
}

/// Answer one request line.
pub async fn respond(
    line: &[u8],
    tools: &Arc<ToolSet>,
    capabilities: &Capabilities,
    answer_within: Duration,
) -> Value {
    let Ok(request) = serde_json::from_slice::<Value>(line) else {
        return failure(
            Value::Null,
            ToolError::new(400, "Each line is one JSON request"),
        );
    };
    let id = request.get("id").cloned().unwrap_or(Value::Null);
    let Some(principal) = request
        .get("cap")
        .and_then(Value::as_str)
        .and_then(|token| capabilities.lookup(token))
    else {
        return failure(id, ToolError::new(401, "Unauthorized"));
    };
    let Some(op) = request.get("op").and_then(Value::as_str) else {
        return failure(id, ToolError::new(400, "`op` is required"));
    };
    let mut args = request.get("args").cloned().unwrap_or(Value::Null);
    // A long poll must answer inside the bound: past it the call would go
    // on in the background, and a claim made there would reach nobody.
    // `wait_seconds` is cut to fit (DESIGN-NOTES.md).
    let longest = answer_within.as_secs().saturating_sub(1);
    if let Some(wait) = args.get_mut("wait_seconds")
        && wait.as_u64().is_some_and(|seconds| seconds > longest)
    {
        *wait = json!(longest);
    }
    let result = if op == "tools" {
        Ok(tool_schemas(&principal))
    } else if tools.ledger().rebuilding() {
        Err(ToolError::new(
            503,
            "The board index is being rebuilt; try again shortly",
        ))
    } else {
        // Never cancel a call midway (a write could land unindexed): run
        // it to completion in its own task and stop waiting after a bound.
        let tools = tools.clone();
        let op = op.to_owned();
        let call = tokio::spawn(async move { tools.call(&principal, &op, &args).await });
        match tokio::time::timeout(answer_within, call).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => Err(ToolError::new(500, "The board call failed")),
            Err(_) => Err(ToolError::new(
                503,
                "The board is busy; retry with the same idempotency key",
            )),
        }
    };
    let response = match result {
        Ok(result) => json!({"id": id, "ok": true, "result": result}),
        Err(error) => failure(id.clone(), error),
    };
    // The bridge reads at most 32 KiB per line; tools fit their results,
    // this is the backstop.
    if serde_json::to_vec(&response).map_or(true, |bytes| bytes.len() >= MAX_LINE) {
        return failure(
            id,
            ToolError::new(413, "The result is over 32 KiB; ask for less"),
        );
    }
    response
}
