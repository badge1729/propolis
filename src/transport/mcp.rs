//! Newline-delimited JSON-RPC over stdio. Call cancellation abandons the
//! caller's wait. Only an explicit workspace cancel can stop a durable job.
use super::{Client, RequestLine, request_lines};
use anyhow::Result;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    io::{self, Write},
    sync::{Arc, Condvar, Mutex},
    thread,
};

const VERSIONS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];
const NORMAL_CALLS: usize = 64;
const INSTRUCTIONS: &str =
    "Open by title or resume by root. Programs and Lean run with local privileges.";

fn reply(mut payload: Value, id: &Value) -> io::Result<()> {
    payload["id"] = id.clone();
    payload["jsonrpc"] = "2.0".into();
    let mut out = io::stdout().lock();
    writeln!(out, "{payload}")?;
    out.flush()
}

fn error(id: &Value, code: i32, message: &str) -> io::Result<()> {
    reply(json!({"error":{"code":code,"message":message}}), id)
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

    fn finish(&self, id: &Value, number: u64, answer: Value) {
        self.finish_with(id, number, || {
            let mut payload = json!({"result":{
                "content":[{"type":"text","text":answer.to_string()}],
                "isError":answer["status"]=="error"
            }});
            payload["result"]["structuredContent"] = answer;
            reply(payload, id)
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

    fn call(
        self: &Arc<Self>,
        client: Arc<Client>,
        id: Value,
        ticket: u64,
        args: Value,
    ) -> Result<()> {
        let mut state = self.state.lock().unwrap();
        if !super::has_capacity(state.active, NORMAL_CALLS, &args) {
            drop(state);
            error(&id, -32000, "Too many active calls")?;
            return Ok(());
        }
        state.requests.insert(id.clone(), Phase::Running(ticket));
        state.active += 1;
        drop(state);

        let pending = self.clone();
        let request_id = id.clone();
        let worker = thread::Builder::new()
            .name("propolis-mcp".into())
            .spawn(move || {
                let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    client.call_observed(args, || pending.cancelled(&request_id, ticket))
                }));
                let answer = match run {
                    Ok(Ok(answer)) => answer,
                    Ok(Err(e)) => crate::diagnostic(e),
                    Err(_) => json!({"status":"error","error":"Workspace call failed"}),
                };
                pending.finish(&request_id, ticket, answer);
            });
        if let Err(err) = worker {
            self.finish(
                &id,
                ticket,
                json!({"status":"error","error":format!("Starting MCP call: {err}")}),
            );
        }
        Ok(())
    }
}

pub fn mcp_stdio(client: Arc<Client>) -> Result<()> {
    let pending = Arc::new(Pending::default());
    let result = serve(&client, &pending);
    // Read errors and synchronous replies can also terminate the session.
    // Release outstanding waits even when no tool worker observed the failure.
    pending.state.lock().unwrap().disconnected = true;
    result
}

fn serve(client: &Arc<Client>, pending: &Arc<Pending>) -> Result<()> {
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
            || req
                .get("id")
                .is_some_and(|v| !(v.is_i64() || v.is_u64() || v.is_string()))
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
        match method {
            "ping" => reply(json!({"result":{}}), &id)?,
            "initialize" => {
                initialized = true;
                let version = req["params"]["protocolVersion"]
                    .as_str()
                    .filter(|v| VERSIONS.contains(v))
                    .unwrap_or(VERSIONS[0]);
                reply(
                    json!({"result":{
                        "protocolVersion":version, "capabilities":{"tools":{}},
                        "serverInfo":{"name":"propolis-workspace","version":env!("CARGO_PKG_VERSION")},
                        "instructions":format!("{} {INSTRUCTIONS} {} {}", crate::WORKSPACE_HINT, crate::protocol::COMPLETION, crate::WRITING_HINT)
                    }}),
                    &id,
                )?;
            }
            _ if !initialized => error(&id, -32002, "Initialize the session first")?,
            "tools/list" => reply(
                json!({"result":{"tools":[{
                    "name":"propolis_run",
                    "description":"Investigate a question in Propolis, run experiments, verify Lean proofs and publish the result.",
                    "inputSchema":crate::schema()
                }]}}),
                &id,
            )?,
            "tools/call" => {
                if req["params"]["name"] != "propolis_run" {
                    error(&id, -32602, "Unknown tool")?;
                    continue;
                }
                let args = if let Some(args) = req["params"].get_mut("arguments") {
                    args.take()
                } else {
                    json!({})
                };
                if !args.is_object() {
                    error(&id, -32602, "Tool arguments must be a JSON object")?;
                    continue;
                }
                pending.call(client.clone(), id, ticket as u64, args)?;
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
        pending.finish(&id, 1, json!({}));
        let state = pending.state.lock().unwrap();
        assert_eq!(state.requests[&id], Phase::Running(2));
        assert_eq!(state.active, 1);
    }
}
