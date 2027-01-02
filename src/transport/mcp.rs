//! Newline-delimited JSON-RPC over stdio. Call cancellation abandons the
//! caller's wait. Only an explicit workspace cancel can stop a durable job.
mod tools;
use super::{Client, RequestLine, request_lines};
use anyhow::Result;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    io::{self, Write},
    sync::{Arc, Condvar, Mutex},
    thread,
};
use tools::Tools;

const MODERN: &str = "2026-07-28";
const VERSION_KEY: &str = "io.modelcontextprotocol/protocolVersion";
const CAPABILITIES: &str = "io.modelcontextprotocol/clientCapabilities";
const VERSIONS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];
const NORMAL_CALLS: usize = 64;
const INSTRUCTIONS: &str = "Open by title or resume by root. Reuse {root,id,revision} pins. Forward returned requests unchanged via propolis_run. Programs and Lean run with local privileges.";

fn reply(mut payload: Value, id: &Value) -> io::Result<()> {
    payload["id"] = id.clone();
    payload["jsonrpc"] = "2.0".into();
    emit(payload)
}

fn emit(payload: Value) -> io::Result<()> {
    let mut out = io::stdout().lock();
    writeln!(out, "{payload}")?;
    out.flush()
}

fn error(id: &Value, code: i32, message: &str) -> io::Result<()> {
    reply(json!({"error":{"code":code,"message":message}}), id)
}

fn complete(id: &Value, modern: bool, mut result: Value) -> io::Result<()> {
    if modern {
        result["resultType"] = "complete".into();
    }
    let mut payload = Value::Null;
    payload["result"] = result;
    reply(payload, id)
}

fn identifier(v: &Value) -> bool {
    v.is_i64() || v.is_u64() || v.is_string()
}

struct Call {
    id: Value,
    ticket: u64,
    modern: bool,
    progress: Option<Value>,
    route: crate::protocol::Route,
}

impl Call {
    fn progress(&self, step: u8, message: &str) -> io::Result<()> {
        if let Some(token) = &self.progress {
            emit(json!({"jsonrpc":"2.0","method":"notifications/progress",
                "params":{"progressToken":token,"progress":step,"total":1,"message":message}}))?;
        }
        Ok(())
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Phase {
    Running(u64),
    Replying,
}

#[derive(Default)]
struct State {
    requests: HashMap<Value, Phase>,
    active: usize,
    disconnected: bool,
}

#[derive(Default)]
struct Pending {
    state: Mutex<State>,
    changed: Condvar,
}

impl Pending {
    fn cancel(&self, id: &Value) {
        let mut state = self.state.lock().unwrap();
        if matches!(state.requests.get(id), Some(Phase::Running(_))) {
            state.requests.remove(id);
            self.changed.notify_all();
        }
    }

    fn cancelled(&self, id: &Value, number: u64) -> bool {
        let state = self.state.lock().unwrap();
        state.disconnected || state.requests.get(id) != Some(&Phase::Running(number))
    }

    fn finish(&self, call: &Call, answer: Value) {
        self.finish_with(&call.id, call.ticket, || {
            call.progress(1, "Workspace reply ready")?;
            let mut result = json!({
                "content":[{"type":"text","text":answer.to_string()}],
                "isError":answer["status"]=="error"
            });
            result["structuredContent"] = answer;
            complete(&call.id, call.modern, result)
        });
    }

    fn finish_with(&self, id: &Value, number: u64, send: impl FnOnce() -> io::Result<()>) {
        let mut state = self.state.lock().unwrap();
        // The same ID can refer to a newer call after cancellation.
        if state.requests.get(id) == Some(&Phase::Running(number)) {
            if !state.disconnected {
                // Keep the ID reserved through the flush. A late cancellation
                // cannot retract bytes already being written or free the ID
                // for another edit. Other requests remain cancellable.
                state.requests.insert(id.clone(), Phase::Replying);
                drop(state);
                let failed = send().is_err();
                state = self.state.lock().unwrap();
                state.disconnected |= failed;
            }
            state.requests.remove(id);
        }
        state.active -= 1;
        self.changed.notify_all();
    }

    fn call(self: &Arc<Self>, client: Arc<Client>, call: Call, args: Value) -> Result<()> {
        let id = &call.id;
        let mut state = self.state.lock().unwrap();
        if !super::has_capacity(state.active, NORMAL_CALLS, &args) {
            drop(state);
            error(id, -32000, "Too many active calls")?;
            return Ok(());
        }
        state
            .requests
            .insert(id.clone(), Phase::Running(call.ticket));
        state.active += 1;
        drop(state);

        let pending = self.clone();
        call.progress(0, "Dispatching workspace request")?;
        let call = Arc::new(call);
        let task = call.clone();
        let worker = thread::Builder::new()
            .name("propolis-mcp".into())
            .spawn(move || {
                let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    client.call_observed(args, task.route, || {
                        pending.cancelled(&task.id, task.ticket)
                    })
                }));
                let answer = match run {
                    Ok(Ok(answer)) => answer,
                    Ok(Err(e)) => crate::diagnostic_for(e, task.route),
                    Err(_) => json!({"status":"error","error":"Workspace call failed"}),
                };
                pending.finish(&task, answer);
            });
        if let Err(err) = worker {
            self.finish(
                &call,
                json!({"status":"error","error":format!("Starting MCP call: {err}")}),
            );
        }
        Ok(())
    }
}

pub fn mcp_stdio(client: Arc<Client>) -> Result<()> {
    mcp_workspaces(&[client])
}

/// Serve an immutable set of host-authorized projects on one connection.
pub fn mcp_workspaces(clients: &[Arc<Client>]) -> Result<()> {
    let tools = Tools::new(clients)?;
    let pending = Arc::new(Pending::default());
    let result = serve(&tools, &pending);
    // Read errors and synchronous replies can also terminate the session.
    // Release outstanding waits even when no tool worker observed the failure.
    pending.state.lock().unwrap().disconnected = true;
    for client in clients {
        client.shutdown();
    }
    result
}

fn serve(tools: &Tools<'_>, pending: &Arc<Pending>) -> Result<()> {
    let mut initialized = false;
    for (ticket, line) in request_lines(io::stdin().lock()).enumerate() {
        let mut req = match line? {
            RequestLine::Message(q) => q,
            RequestLine::TooLarge => {
                error(&Value::Null, -32600, "Request too large")?;
                continue;
            }
            RequestLine::Invalid(_) => {
                error(&Value::Null, -32700, "Invalid JSON")?;
                continue;
            }
        };
        if req["jsonrpc"] != "2.0"
            || !req["method"].is_string()
            || req.get("id").is_some_and(|v| !identifier(v))
        {
            error(&Value::Null, -32600, "Invalid JSON-RPC request")?;
            continue;
        }
        let method = req["method"].as_str().unwrap();
        if req.get("id").is_none() {
            if method == "notifications/cancelled" {
                pending.cancel(&req["params"]["requestId"]);
            }
            continue;
        }
        let id = req["id"].clone();
        let state = pending.state.lock().unwrap();
        if state.disconnected {
            return Ok(());
        }
        if state.requests.contains_key(&id) {
            drop(state);
            error(&id, -32600, "Duplicate request ID")?;
            continue;
        }
        drop(state);
        if req.get("params").is_some_and(|p| !p.is_object()) {
            error(&id, -32602, "Expected object parameters")?;
            continue;
        }
        // New clients send metadata on each request. Discovery never
        // changes the state of the legacy handshake.
        let meta = &req["params"]["_meta"];
        if req["params"].get("_meta").is_some_and(|m| !m.is_object()) {
            error(&id, -32602, "Expected object metadata")?;
            continue;
        }
        let modern = meta.get(VERSION_KEY).is_some()
            || method == "server/discover"
            || meta.get(CAPABILITIES).is_some();
        if modern {
            let Some(version) = meta[VERSION_KEY].as_str() else {
                error(&id, -32602, "Missing MCP protocol version")?;
                continue;
            };
            if version != MODERN {
                reply(
                    json!({"error":{"code":-32022,"message":"Unsupported protocol version",
                    "data":{"supported":[MODERN],"requested":version}}}),
                    &id,
                )?;
                continue;
            }
            if !meta[CAPABILITIES].is_object() {
                error(&id, -32602, "Missing MCP client capabilities")?;
                continue;
            }
        }
        match method {
            "ping" => complete(&id, modern, json!({}))?,
            "server/discover" | "initialize" => {
                let info = json!({"name":"propolis","version":env!("CARGO_PKG_VERSION")});
                let mut result =
                    json!({"capabilities":{"tools":{}},"instructions":tools.instructions()});
                if method == "server/discover" {
                    result["supportedVersions"] = json!([MODERN]);
                    result["_meta"] = json!({"io.modelcontextprotocol/serverInfo":info});
                } else {
                    if initialized || modern {
                        error(&id, -32600, "Unexpected initialize")?;
                        continue;
                    }
                    initialized = true;
                    let version = req["params"]["protocolVersion"]
                        .as_str()
                        .filter(|v| VERSIONS.contains(v))
                        .unwrap_or(VERSIONS[0]);
                    result["protocolVersion"] = version.into();
                    result["serverInfo"] = info;
                }
                complete(&id, modern, result)?;
            }
            _ if !modern && !initialized => error(
                &id,
                if req["params"].get("_meta").is_some() {
                    -32602
                } else {
                    -32002
                },
                "Initialize first or send MCP request metadata",
            )?,
            "tools/list" => complete(&id, modern, json!({"tools":tools.list()}))?,
            "tools/call" => {
                let progress = meta.get("progressToken").cloned();
                if progress.as_ref().is_some_and(|token| !identifier(token)) {
                    error(&id, -32602, "Invalid progress token")?;
                    continue;
                }
                match tools.resolve(&mut req["params"]) {
                    Ok((client, route, args)) => pending.call(
                        client,
                        Call {
                            id,
                            ticket: ticket as u64,
                            modern,
                            progress,
                            route,
                        },
                        args,
                    )?,
                    Err(message) => error(&id, -32602, message)?,
                }
            }
            _ => error(&id, -32601, "Unknown method")?,
        }
    }
    // Drain outstanding requests on stdin EOF without blocking on cancelled
    // requests. They may still be running in the persistent service.
    let mut state = pending.state.lock().unwrap();
    while !state.disconnected && !state.requests.is_empty() {
        state = pending.changed.wait(state).unwrap();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_flush_withdraws_other_waits() {
        let pending = Pending::default();
        let mut state = pending.state.lock().unwrap();
        state.active = 2;
        state.requests.insert(json!(1), Phase::Running(1));
        state.requests.insert(json!(2), Phase::Running(2));
        drop(state);
        pending.finish_with(&json!(1), 1, || Err(io::ErrorKind::BrokenPipe.into()));
        assert!(pending.cancelled(&json!(2), 2));
        pending.finish_with(&json!(2), 2, || panic!("sent after disconnect"));
        let state = pending.state.lock().unwrap();
        assert_eq!(state.active, 0);
        assert!(state.requests.is_empty());
    }

    #[test]
    fn flushing_an_answer_allows_cancellation_and_keeps_the_writer_counted() {
        let pending = Pending::default();
        let mut state = pending.state.lock().unwrap();
        for number in 1..=2 {
            state.active += 1;
            state.requests.insert(json!(number), Phase::Running(number));
        }
        drop(state);
        pending.finish_with(&json!(1), 1, || {
            let state = pending
                .state
                .try_lock()
                .expect("stdout held the request lock");
            assert_eq!(state.active, 2);
            drop(state);
            pending.cancel(&json!(1));
            pending.cancel(&json!(2));
            let state = pending.state.lock().unwrap();
            assert_eq!(state.requests.get(&json!(1)), Some(&Phase::Replying));
            assert!(!state.requests.contains_key(&json!(2)));
            Ok(())
        });
        pending.finish_with(&json!(2), 2, || panic!("cancelled response was sent"));
        let state = pending.state.lock().unwrap();
        assert_eq!(state.active, 0);
        assert!(state.requests.is_empty());
    }

    #[test]
    fn cancellation_abandons_the_wait_but_keeps_a_reused_id() {
        let pending = Pending::default();
        let id = json!("reusable");
        let reserve = |number| {
            let mut state = pending.state.lock().unwrap();
            state.active += 1;
            state.requests.insert(id.clone(), Phase::Running(number));
        };
        reserve(1);
        assert!(!pending.cancelled(&id, 1));
        pending.cancel(&id);
        assert!(pending.cancelled(&id, 1));
        reserve(2);
        assert!(pending.cancelled(&id, 1));
        pending.finish_with(&id, 1, || panic!("stale response sent"));
        let state = pending.state.lock().unwrap();
        assert_eq!(state.requests[&id], Phase::Running(2));
        assert_eq!(state.active, 1);
    }
}
