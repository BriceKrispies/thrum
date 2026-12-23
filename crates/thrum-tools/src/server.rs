//! JSON-RPC 2.0 over localhost HTTP, plus a WebSocket event stream.
//!
//! The server threads never touch the session. Each request is forwarded over a
//! channel to whoever owns the [`Session`] (the studio's main loop or the headless
//! serve loop), which executes it between simulation ticks via [`pump`] and replies.
//! Both listeners bind to 127.0.0.1 only, and requests carrying a non-local `Origin`
//! header are refused, so a web page cannot drive the tools.
use crate::session::{Session, ToolError};
use serde_json::{json, Value};
use std::io::Read;
use std::net::TcpListener;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub struct RpcRequest {
    pub method: String,
    pub params: Value,
    pub reply: Sender<Result<Value, ToolError>>,
}

pub struct Server {
    pub port: u16,
    pub requests: Receiver<RpcRequest>,
    /// Push events here to broadcast them to WebSocket subscribers.
    pub events: Sender<Value>,
}

fn rpc_error(id: Value, code: i32, message: &str, data: Value) -> Value {
    let mut e = json!({"code": code, "message": message});
    if !data.is_null() {
        e["data"] = data;
    }
    json!({"jsonrpc": "2.0", "id": id, "error": e})
}

fn handle_one(call: &Value, tx: &Sender<RpcRequest>) -> Option<Value> {
    let id = call.get("id").cloned().unwrap_or(Value::Null);
    let Some(method) = call.get("method").and_then(|m| m.as_str()) else {
        return Some(rpc_error(id, -32600, "invalid request: `method` is required", Value::Null));
    };
    let params = call.get("params").cloned().unwrap_or(Value::Null);
    let (rtx, rrx) = channel();
    if tx.send(RpcRequest { method: method.to_string(), params, reply: rtx }).is_err() {
        return Some(rpc_error(id, -32603, "the session is shutting down", Value::Null));
    }
    let result = rrx.recv_timeout(Duration::from_secs(600));
    // A request without an id is a notification: it is executed but not answered.
    call.get("id")?;
    Some(match result {
        Ok(Ok(v)) => json!({"jsonrpc": "2.0", "id": id, "result": v}),
        Ok(Err(e)) => rpc_error(id, e.code, &e.message, e.data),
        Err(_) => rpc_error(id, -32603, "timed out waiting for the session", Value::Null),
    })
}

/// Start the HTTP (`port`) and WebSocket (`port + 1`) listeners on 127.0.0.1.
pub fn start(port: u16) -> Result<Server, String> {
    let http = tiny_http::Server::http(("127.0.0.1", port)).map_err(|e| format!("cannot bind 127.0.0.1:{port}: {e}"))?;
    let ws = TcpListener::bind(("127.0.0.1", port + 1)).map_err(|e| format!("cannot bind 127.0.0.1:{}: {e}", port + 1))?;
    let (req_tx, req_rx) = channel::<RpcRequest>();
    let (ev_tx, ev_rx) = channel::<Value>();

    std::thread::Builder::new()
        .name("thrum-http".into())
        .spawn(move || {
            for mut request in http.incoming_requests() {
                let tx = req_tx.clone();
                let respond = |request: tiny_http::Request, status: u16, body: String| {
                    let header = tiny_http::Header::from_bytes(&b"Content-Type"[..], &b"application/json"[..]);
                    let mut resp = tiny_http::Response::from_string(body).with_status_code(status);
                    if let Ok(h) = header {
                        resp = resp.with_header(h);
                    }
                    let _ = request.respond(resp);
                };
                let origin_ok = request.headers().iter().filter(|h| h.field.equiv("Origin")).all(|h| {
                    let v = h.value.as_str();
                    v.starts_with("http://127.0.0.1") || v.starts_with("http://localhost") || v == "null"
                });
                if !origin_ok {
                    respond(request, 403, json!({"error": "cross-origin requests are refused"}).to_string());
                    continue;
                }
                let url = request.url().to_string();
                match (request.method(), url.as_str()) {
                    (tiny_http::Method::Get, "/health") => respond(request, 200, json!({"ok": true, "service": "thrum"}).to_string()),
                    (tiny_http::Method::Get, "/api") => respond(request, 200, crate::catalogue(None, true).to_string()),
                    (tiny_http::Method::Post, "/rpc") | (tiny_http::Method::Post, "/") => {
                        let mut body = String::new();
                        if request.as_reader().take(64 * 1024 * 1024).read_to_string(&mut body).is_err() {
                            respond(request, 400, rpc_error(Value::Null, -32700, "unreadable body", Value::Null).to_string());
                            continue;
                        }
                        // Calls may block on the session, so answer on a worker thread.
                        std::thread::spawn(move || {
                            let out = match serde_json::from_str::<Value>(&body) {
                                Err(e) => Some(rpc_error(Value::Null, -32700, &format!("parse error: {e}"), Value::Null)),
                                Ok(Value::Array(calls)) => {
                                    let replies: Vec<Value> = calls.iter().filter_map(|c| handle_one(c, &tx)).collect();
                                    (!replies.is_empty()).then_some(Value::Array(replies))
                                }
                                Ok(call) => handle_one(&call, &tx),
                            };
                            match out {
                                Some(v) => respond(request, 200, v.to_string()),
                                None => respond(request, 204, String::new()),
                            }
                        });
                    }
                    _ => respond(request, 404, json!({"error": "POST JSON-RPC 2.0 to /rpc; GET /api for the tool catalogue; GET /health"}).to_string()),
                }
            }
        })
        .map_err(|e| e.to_string())?;

    // WebSocket fan-out: one channel per client.
    let clients: Arc<Mutex<Vec<Sender<String>>>> = Arc::new(Mutex::new(Vec::new()));
    let hub = clients.clone();
    std::thread::Builder::new()
        .name("thrum-events".into())
        .spawn(move || {
            for ev in ev_rx {
                let text = ev.to_string();
                if let Ok(mut list) = hub.lock() {
                    list.retain(|c| c.send(text.clone()).is_ok());
                }
            }
        })
        .map_err(|e| e.to_string())?;
    std::thread::Builder::new()
        .name("thrum-ws".into())
        .spawn(move || {
            for stream in ws.incoming().flatten() {
                let (tx, rx) = channel::<String>();
                if let Ok(mut list) = clients.lock() {
                    list.push(tx);
                }
                std::thread::spawn(move || {
                    let Ok(mut socket) = tungstenite::accept(stream) else { return };
                    let _ = socket
                        .send(tungstenite::Message::text(json!({"type": "hello", "service": "thrum", "events": ["trace", "tool", "reload"]}).to_string()));
                    for text in rx {
                        if socket.send(tungstenite::Message::text(text)).is_err() {
                            break;
                        }
                    }
                });
            }
        })
        .map_err(|e| e.to_string())?;

    tracing::info!(port, ws_port = port + 1, "JSON-RPC server listening on 127.0.0.1");
    Ok(Server { port, requests: req_rx, events: ev_tx })
}

/// Execute pending requests against the session. Call between simulation ticks.
/// Returns the number of requests handled.
pub fn pump(session: &mut Session, server: &Server, max: usize) -> usize {
    let mut n = 0;
    while n < max {
        match server.requests.try_recv() {
            Ok(req) => {
                let result = session.call(&req.method, req.params);
                let _ = req.reply.send(result);
                n += 1;
            }
            Err(_) => break,
        }
    }
    n
}

/// Minimal blocking JSON-RPC client over HTTP/1.1, for the CLI and tests.
pub fn rpc_call(url: &str, method: &str, params: Value) -> Result<Value, ToolError> {
    use std::io::Write;
    let rest = url.strip_prefix("http://").ok_or_else(|| ToolError::invalid("only http:// URLs are supported"))?;
    let (host, path) = rest.split_once('/').map(|(h, p)| (h, format!("/{p}"))).unwrap_or((rest, "/rpc".to_string()));
    let body = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}).to_string();
    let mut stream = std::net::TcpStream::connect(host).map_err(|e| ToolError::failed(format!("cannot connect to {host}: {e}")))?;
    stream.set_read_timeout(Some(Duration::from_secs(600))).ok();
    let req =
        format!("POST {path} HTTP/1.1\r\nHost: {host}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
    stream.write_all(req.as_bytes()).map_err(|e| ToolError::failed(e.to_string()))?;
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).map_err(|e| ToolError::failed(e.to_string()))?;
    let text = String::from_utf8_lossy(&raw);
    let (head, payload) = text.split_once("\r\n\r\n").ok_or_else(|| ToolError::failed("malformed HTTP response"))?;
    let payload = if head.to_ascii_lowercase().contains("transfer-encoding: chunked") {
        let mut out = String::new();
        let mut rest = payload;
        while let Some((len, tail)) = rest.split_once("\r\n") {
            let n = usize::from_str_radix(len.trim(), 16).unwrap_or(0);
            if n == 0 || tail.len() < n {
                break;
            }
            out.push_str(&tail[..n]);
            rest = tail[n..].trim_start_matches("\r\n");
        }
        out
    } else {
        payload.to_string()
    };
    let v: Value = serde_json::from_str(&payload).map_err(|e| ToolError::failed(format!("bad response: {e}")))?;
    if let Some(err) = v.get("error") {
        return Err(ToolError {
            code: err["code"].as_i64().unwrap_or(-32000) as i32,
            message: err["message"].as_str().unwrap_or("error").to_string(),
            data: err.get("data").cloned().unwrap_or(Value::Null),
        });
    }
    Ok(v.get("result").cloned().unwrap_or(Value::Null))
}
