//! A minimal HTTP/1.1 JSON-RPC client for the local endpoint. Loopback only, so no TLS and no
//! HTTP client crate.

use crate::Endpoint;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

#[derive(Debug)]
pub struct ClientError(pub String);

impl std::fmt::Display for ClientError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// Posts one JSON-RPC message. `Ok(None)` when the server accepted a notification.
pub async fn post(endpoint: &Endpoint, msg: &Value) -> Result<Option<Value>, ClientError> {
    let err = |e: std::io::Error| ClientError(format!("Hermit at port {}: {e}", endpoint.port));
    let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", endpoint.port))
        .await
        .map_err(err)?;
    let body = msg.to_string();
    let req = format!(
        "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nAuthorization: Bearer {}\r\nContent-Type: application/json\r\n\
         Accept: application/json, text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        endpoint.port,
        endpoint.token,
        body.len()
    );
    stream.write_all(req.as_bytes()).await.map_err(err)?;
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).await.map_err(err)?;
    let text = String::from_utf8_lossy(&raw);
    let (head, body) = text
        .split_once("\r\n\r\n")
        .ok_or_else(|| ClientError("malformed HTTP response".into()))?;
    let status: u16 = head
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let body = if head
        .to_ascii_lowercase()
        .contains("transfer-encoding: chunked")
    {
        dechunk(body)
    } else {
        body.to_owned()
    };
    match status {
        200 => serde_json::from_str(&body)
            .map(Some)
            .map_err(|e| ClientError(format!("bad JSON from Hermit: {e}"))),
        202 => Ok(None),
        _ => Err(ClientError(format!(
            "Hermit answered HTTP {status}: {}",
            body.trim()
        ))),
    }
}

fn dechunk(body: &str) -> String {
    let mut out = String::new();
    let mut rest = body;
    while let Some((size, tail)) = rest.split_once("\r\n") {
        let Ok(n) = usize::from_str_radix(size.trim(), 16) else {
            break;
        };
        if n == 0 || tail.len() < n {
            break;
        }
        out.push_str(&tail[..n]);
        rest = tail[n..].trim_start_matches("\r\n");
    }
    out
}

/// Calls one tool; returns its structured result, or the tool's error text.
pub async fn call_tool(endpoint: &Endpoint, name: &str, args: Value) -> Result<Value, ClientError> {
    let msg = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": name, "arguments": args } });
    let reply = post(endpoint, &msg)
        .await?
        .ok_or_else(|| ClientError("no reply".into()))?;
    if let Some(e) = reply.get("error") {
        return Err(ClientError(
            e["message"].as_str().unwrap_or("error").to_owned(),
        ));
    }
    let result = &reply["result"];
    if result["isError"].as_bool().unwrap_or(false) {
        return Err(ClientError(
            result["content"][0]["text"]
                .as_str()
                .unwrap_or("tool failed")
                .to_owned(),
        ));
    }
    Ok(result["structuredContent"].clone())
}
