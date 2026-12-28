//! Newline-delimited JSON-RPC over stdio. Call cancellation abandons the
//! caller's wait. Only an explicit workspace cancel can stop a durable job.
use super::{Client, RequestLine, request_lines};
use anyhow::{Context, Result};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    io::{self, Write},
    net::{Shutdown, TcpStream},
    sync::{Arc, Condvar, Mutex},
    thread,
};

const VERSIONS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];
const MAX_CALLS: usize = 64;
const INSTRUCTIONS: &str = "Resume with {}. Share a root per conjecture. Choose a distinct agent, reuse an area for related work and give each record a short title. Link findings to the approach and update its handoff with the next step. Use guide for examples or schema for options. Trusted local projects only. Programs and Lean run with host privileges.";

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

struct Ticket {
    number: u64,
    // Each persistent call has a private connection. Closing it releases
    // the waiting MCP worker without cancelling a shared computation.
    connection: Option<TcpStream>,
}

#[derive(Default)]
struct State {
    requests: HashMap<Value, Ticket>,
    active: usize,
    writing: usize,
    disconnected: bool,
}

#[derive(Default)]
struct Pending {
    state: Mutex<State>,
    changed: Condvar,
}

impl Pending {
    fn cancel(&self, id: &Value) {
        let task = self.state.lock().unwrap().requests.remove(id);
        if let Some(stream) = task.and_then(|t| t.connection) {
            let _ = stream.shutdown(Shutdown::Both);
        }
        self.changed.notify_all();
    }

    fn attach(&self, id: &Value, number: u64, stream: &TcpStream) -> Result<()> {
        let mut state = self.state.lock().unwrap();
        let task = state
            .requests
            .get_mut(id)
            .filter(|task| task.number == number)
            .context("MCP call cancelled before dispatch")?;
        task.connection = Some(stream.try_clone()?);
        Ok(())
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
        if state.requests.get(id).is_some_and(|t| t.number == number) {
            state.requests.remove(id);
            if !state.disconnected {
                // A full stdout pipe must not prevent the input reader from
                // cancelling other requests. Keep the writer in the EOF drain
                // until the entire response has been flushed.
                state.writing += 1;
                drop(state);
                let failed = send().is_err();
                state = self.state.lock().unwrap();
                state.writing -= 1;
                state.disconnected |= failed;
            }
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
        if state.active >= MAX_CALLS {
            drop(state);
            error(&id, -32000, "Too many active calls")?;
            return Ok(());
        }
        state.requests.insert(
            id.clone(),
            Ticket {
                number: ticket,
                connection: None,
            },
        );
        state.active += 1;
        drop(state);

        let pending = self.clone();
        let request_id = id.clone();
        let worker = thread::Builder::new()
            .name("propolis-mcp".into())
            .spawn(move || {
                let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    client.call_observed(args, |stream| pending.attach(&request_id, ticket, stream))
                }));
                let answer = match run {
                    Ok(Ok(answer)) => answer,
                    Ok(Err(e)) => json!({"status":"error","error":format!("{e:#}")}),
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
    let mut initialized = false;
    let pending = Arc::new(Pending::default());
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
                        "instructions":INSTRUCTIONS
                    }}),
                    &id,
                )?;
            }
            _ if !initialized => error(&id, -32002, "Initialize the session first")?,
            "tools/list" => reply(
                json!({"result":{"tools":[{
                    "name":"propolis_run",
                    "description":INSTRUCTIONS,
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
    while !state.disconnected && (!state.requests.is_empty() || state.writing != 0) {
        state = pending.changed.wait(state).unwrap();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::Read,
        net::{Ipv4Addr, TcpListener},
        time::Duration,
    };

    #[test]
    fn flushing_an_answer_allows_cancellation_and_keeps_the_writer_counted() {
        let pending = Pending::default();
        let mut state = pending.state.lock().unwrap();
        for number in 1..=2 {
            state.active += 1;
            state.requests.insert(
                json!(number),
                Ticket {
                    number,
                    connection: None,
                },
            );
        }
        drop(state);
        pending.finish_with(&json!(1), 1, || {
            let state = pending
                .state
                .try_lock()
                .expect("stdout held the request lock");
            assert_eq!(state.writing, 1);
            assert_eq!(state.active, 2);
            drop(state);
            pending.cancel(&json!(2));
            Ok(())
        });
        pending.finish_with(&json!(2), 2, || panic!("cancelled response was sent"));
        let state = pending.state.lock().unwrap();
        assert_eq!(state.active, 0);
        assert_eq!(state.writing, 0);
        assert!(state.requests.is_empty());
    }

    #[test]
    fn cancellation_closes_the_wait_but_keeps_a_reused_id() -> Result<()> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let client = TcpStream::connect(listener.local_addr()?)?;
        let (mut server, _) = listener.accept()?;
        server.set_read_timeout(Some(Duration::from_secs(2)))?;
        let pending = Pending::default();
        let id = json!("reusable");
        let reserve = |number| {
            let mut state = pending.state.lock().unwrap();
            state.active += 1;
            state.requests.insert(
                id.clone(),
                Ticket {
                    number,
                    connection: None,
                },
            );
        };
        reserve(1);
        pending.attach(&id, 1, &client)?;
        pending.cancel(&id);
        assert_eq!(server.read(&mut [0; 1])?, 0);

        reserve(2);
        assert!(pending.attach(&id, 1, &client).is_err());
        pending.finish(&id, 1, json!({}));
        let state = pending.state.lock().unwrap();
        assert_eq!(state.requests[&id].number, 2);
        assert_eq!(state.active, 1);
        Ok(())
    }
}
