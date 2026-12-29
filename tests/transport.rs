//! Exercise the shipping executable with a disposable project and a private
//! discovery directory. Never communicate with any user's live projects.
use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::{Ipv4Addr, TcpStream},
    path::PathBuf,
    process::{Command, Output, Stdio},
    time::Duration,
};

const EXE: &str = env!("CARGO_BIN_EXE_propolis");

struct Project {
    _temp: tempfile::TempDir,
    project: PathBuf,
    sessions: PathBuf,
}
impl Project {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().join("Proofs α β");
        fs::create_dir(&project).unwrap();
        Self {
            project,
            sessions: temp.path().join("registry"),
            _temp: temp,
        }
    }

    fn cli(&self) -> Command {
        let mut cmd = Command::new(EXE);
        cmd.env("PROPOLIS_WORKSPACE_SESSION_DIR", &self.sessions)
            .arg("--project")
            .arg(&self.project);
        cmd
    }
    fn run(&self, args: &[&str]) -> Value {
        let output = self.cli().args(args).output().unwrap();
        success_json(&output)
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        if self.sessions.exists() {
            let _ = self.cli().arg("stop").output();
        }
    }
}

fn success(output: &Output) {
    assert!(
        output.status.success(),
        "{} {} {}",
        output.status,
        String::from_utf8_lossy(&output.stderr),
        String::from_utf8_lossy(&output.stdout)
    );
}
fn success_json(output: &Output) -> Value {
    success(output);
    serde_json::from_slice(&output.stdout).unwrap()
}

fn lines(command: &mut Command, stdin: impl AsRef<[u8]>) -> Vec<Value> {
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(stdin.as_ref())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    success(&output);
    std::str::from_utf8(&output.stdout)
        .unwrap()
        .lines()
        .map(|s| serde_json::from_str(s).unwrap())
        .collect()
}

#[test]
fn open_bootstraps_a_project_and_returns_reusable_agent_arguments() {
    let mut p = Project::new();
    p.project = p.project.join("Fresh investigation");
    let failed = p.cli().args(["open", "  "]).output().unwrap();
    assert!(!failed.status.success());
    assert!(!p.project.exists());
    let first = p.run(&["open", "Odd squares"]);
    assert!(p.project.join(".propolis/workspace.sqlite3").is_file());
    assert!(p.project.join(".propolis/.gitignore").is_file());
    assert!(!p.project.join("lean-toolchain").exists());
    assert_eq!(first["project"], p.project.to_str().unwrap());
    let root = first["root"].as_str().unwrap();
    assert_ne!(p.run(&["open", "A separate project"])["root"], root);
    let mut agent = Command::new(EXE);
    agent
        .env("PROPOLIS_WORKSPACE_SESSION_DIR", &p.sessions)
        .args(
            first["agentArgs"]
                .as_array()
                .unwrap()
                .iter()
                .map(|s| s.as_str().unwrap()),
        )
        .args(["--agent", "planner"]);
    let replies = lines(
        &mut agent,
        r#"{"op":"write","area":"Parity","role":"handoff","content":"Find an even factor."}"#,
    );
    assert_eq!(replies[0]["root"], root);
    assert_eq!(replies[0]["agent"], "planner");
    p.run(&["stop"]);
    let second = p.run(&["open", "Odd squares"]);
    assert_eq!(second["root"], root);
    assert_eq!(second["areas"][0]["handoff"], replies[0]["id"]);
    let read = p.run(&["request", "--root", root, r#"{"op":"read","id":"@1"}"#]);
    assert_eq!(read["content"], "Find an even factor.");
    assert_eq!(
        p.run(&["open"])["investigations"].as_array().unwrap().len(),
        2
    );
}

#[test]
fn getting_started_walkthrough_gives_a_new_agent_a_handoff() {
    let p = Project::new();
    let walkthrough = include_str!("../docs/getting-started.md")
        .split_once("```jsonl")
        .expect("Getting started walkthrough")
        .1
        .split_once("```")
        .unwrap()
        .0
        .trim();
    let replies = lines(
        p.cli().args(["agent", "--memory", "--agent", "planner"]),
        walkthrough,
    );
    assert_eq!(replies.len(), walkthrough.lines().count());
    for reply in &replies {
        assert_ne!(reply["status"], "error", "{reply}");
    }
    let resume = replies.last().unwrap();
    assert_eq!(resume["areas"][0]["area"], "Parity");
    assert_eq!(resume["areas"][0]["handoff"], resume["handoffs"][0]["id"]);
    assert_eq!(resume["handoffs"][0]["agent"], "planner");
    assert!(!p.project.join(".propolis").exists());
}

#[test]
fn invalid_utf8_is_local_to_one_line_in_both_stdio_protocols() {
    let p = Project::new();
    let agent = lines(
        p.cli().args(["agent", "--memory"]),
        b"\xff\n\xef\xbb\xbf{\"op\":\"list\"}\r\n",
    );
    assert_eq!(agent.len(), 2);
    assert_eq!(agent[0]["status"], "error");
    assert_eq!(agent[1]["investigations"], json!([]));
    let mcp = lines(
        p.cli().args(["mcp", "--memory"]),
        b"\xff\n{\"jsonrpc\":\"2.0\",\"method\":\"ping\",\"id\":1}",
    );
    assert_eq!(mcp.len(), 2);
    assert_eq!(mcp[0]["error"]["code"], -32700);
    assert_eq!(mcp[1]["result"], json!({}));
}

#[test]
fn invalid_registry_fails_before_project_creation_then_recovers() {
    let p = Project::new();
    let result = p
        .cli()
        .env("PROPOLIS_WORKSPACE_SESSION_DIR", "relative-registry")
        .arg("list")
        .output()
        .unwrap();
    assert!(!result.status.success());
    let message: Value = serde_json::from_slice(&result.stdout).unwrap();
    assert!(
        message["error"]
            .as_str()
            .unwrap()
            .contains("absolute private session directory")
    );
    assert!(!p.project.join(".propolis").exists());
    assert_eq!(p.run(&["list"])["investigations"], json!([]));
}

#[cfg(unix)]
#[test]
fn non_unicode_project_paths_fail_cleanly_before_init_writes_a_pin() {
    use std::{ffi::OsStr, os::unix::ffi::OsStrExt};
    let p = Project::new();
    let path = p.project.join(OsStr::from_bytes(b"invalid\xff"));
    let result = Command::new(EXE).arg("init").arg(&path).output().unwrap();
    assert!(!result.status.success());
    let message: Value = serde_json::from_slice(&result.stdout).unwrap();
    assert!(message["error"].as_str().unwrap().contains("UTF-8"));
    assert!(!path.exists());
}

#[test]
fn init_respects_the_existing_pin_and_agent_recovers_from_bad_input() {
    let p = Project::new();
    assert_eq!(p.run(&["init"])["created"], json!(["lean-toolchain"]));
    let pin = p.project.join("lean-toolchain");
    fs::write(&pin, "custom-version").unwrap();
    assert_eq!(p.run(&["init"])["created"], json!([]));
    assert_eq!(fs::read_to_string(pin).unwrap(), "custom-version");
    let output = lines(
        p.cli().args(["agent", "--memory"]),
        "not json\n[]\n{\"op\":\"list\"}\n{\"op\":\"unknown-operation\"}\n{\"op\":\"list\"}\n",
    );
    assert_eq!(output.len(), 5);
    for i in [0, 1, 3] {
        assert_eq!(output[i]["status"], "error");
    }
    for i in [2, 4] {
        assert_eq!(output[i]["investigations"], json!([]));
    }
    assert_eq!(fs::read_dir(&p.project).unwrap().count(), 1);
    assert!(!p.sessions.exists());
    let doctor = p.run(&["doctor"]);
    assert_eq!(doctor["toolchain"], "custom-version");
    assert_eq!(doctor["serviceRunning"], false);
    assert_eq!(doctor["leanChecked"], false);
    assert!(!p.project.join(".propolis").exists());
}

#[test]
fn generated_mcp_configuration_negotiates_and_drains_calls_after_bad_input() {
    let p = Project::new();
    let config = p.run(&["config", "--memory", "--agent", "analyst"]);
    let server = &config["mcpServers"]["propolis-workspace"];
    let mut command = Command::new(server["command"].as_str().unwrap());
    for item in server["args"].as_array().unwrap() {
        command.arg(item.as_str().unwrap());
    }
    command.env("PROPOLIS_WORKSPACE_SESSION_DIR", &p.sessions);
    let output = lines(
        &mut command,
        r#"bad
{"jsonrpc":"2.0","id":1,"method":"tools/list"}
{"jsonrpc":"2.0","id":2,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}
{"jsonrpc":"2.0","method":"notifications/initialized"}
{"jsonrpc":"2.0","id":3,"method":"tools/list"}
{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"propolis_run","arguments":[]}}
{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"propolis_run","arguments":{"op":"does_not_exist"}}}
{"jsonrpc":"2.0","id":"test","method":"tools/call","params":{"name":"propolis_run","arguments":{"op":"list"}}}
{"jsonrpc":"2.0","id":6,"method":"ping"}
"#,
    );
    assert_eq!(output.len(), 8);
    let by_id = |id: Value| output.iter().find(|x| x["id"] == id).unwrap();
    assert_eq!(by_id(Value::Null)["error"]["code"], -32700);
    assert_eq!(by_id(json!(1))["error"]["code"], -32002);
    assert_eq!(by_id(json!(2))["result"]["protocolVersion"], "2025-06-18");
    let tool = &by_id(json!(3))["result"]["tools"][0];
    assert_eq!(tool["name"], "propolis_run");
    assert_eq!(tool["inputSchema"]["type"], "object");
    assert_eq!(by_id(json!(4))["error"]["code"], -32602);
    assert_eq!(by_id(json!(5))["result"]["isError"], true);
    assert_eq!(by_id(json!(6))["result"], json!({}));
    let result = &by_id(json!("test"))["result"];
    assert_eq!(result["isError"], false);
    assert_eq!(result["structuredContent"]["investigations"], json!([]));
    assert_eq!(
        serde_json::from_str::<Value>(result["content"][0]["text"].as_str().unwrap()).unwrap(),
        result["structuredContent"]
    );
    assert!(!p.project.join(".propolis").exists());
    assert!(!p.sessions.exists());
}

#[test]
fn concurrent_shell_clients_share_a_single_daemon_and_stop_is_idempotent() {
    let p = Project::new();
    let clients: Vec<_> = (0..4)
        .map(|_| {
            p.cli()
                .arg("list")
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap()
        })
        .collect();
    for child in clients {
        assert_eq!(
            success_json(&child.wait_with_output().unwrap())["investigations"],
            json!([])
        );
    }
    let registry: Vec<_> = fs::read_dir(&p.sessions)
        .unwrap()
        .map(|r| r.unwrap().path())
        .collect();
    assert_eq!(registry.len(), 1);
    let endpoint: Value = serde_json::from_slice(&fs::read(&registry[0]).unwrap()).unwrap();
    let port = endpoint["port"].as_u64().unwrap() as u16;
    let mut bad = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
    bad.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
    bad.write_all(&[0; 16]).unwrap();
    let mut reply = [0; 16];
    match bad.read(&mut reply) {
        Ok(n) => assert_eq!(n, 0),
        Err(e) => assert!(matches!(
            e.kind(),
            std::io::ErrorKind::ConnectionReset | std::io::ErrorKind::ConnectionAborted
        )),
    }
    assert_eq!(p.run(&["list"])["investigations"], json!([]));
    assert_eq!(p.run(&["doctor"])["serviceRunning"], true);
    assert_eq!(p.run(&["stop"])["status"], "stopped");
    assert_eq!(fs::read_dir(&p.sessions).unwrap().count(), 0);
    assert_eq!(p.run(&["stop"])["status"], "stopped");
}

#[test]
fn foreground_service_detects_conflicts_and_can_be_restarted_after_a_crash() {
    let p = Project::new();
    let mut server = p.cli().arg("serve").stdout(Stdio::piped()).spawn().unwrap();
    let mut line = String::new();
    BufReader::new(server.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&line).unwrap()["status"],
        "listening"
    );
    assert!(!p.cli().arg("serve").output().unwrap().status.success());
    assert_eq!(p.run(&["list"])["investigations"], json!([]));
    server.kill().unwrap();
    server.wait().unwrap();
    assert_eq!(p.run(&["list"])["investigations"], json!([]));
    assert_eq!(p.run(&["stop"])["status"], "stopped");
}

#[test]
fn a_session_can_default_to_an_investigation_without_changing_other_clients() {
    let p = Project::new();
    let first = p.run(&["request", r#"{"op":"write","objective":"Parity"}"#]);
    let second = p.run(&["request", r#"{"op":"write","objective":"Bounds"}"#]);
    let root = first["root"].as_str().unwrap();
    let requests = format!(
        "{}\n{}\n{}",
        json!({}),
        json!({"op":"write","area":"Residues","content":"Try mod 8."}),
        json!({"root":second["root"]})
    );
    let responses = lines(
        p.cli().args(["agent", "--root", root, "--agent", "alice"]),
        requests,
    );
    assert_eq!(responses[0]["objective"], "Parity");
    assert_eq!(responses[1]["agent"], "alice");
    assert_eq!(responses[1]["root"], root);
    assert_eq!(responses[2]["objective"], "Bounds");
    assert_eq!(
        p.run(&["status"])["investigations"]
            .as_array()
            .unwrap()
            .len(),
        2
    );

    let config = p.run(&["config", "--root", root, "--agent", "bob"]);
    let args = config["mcpServers"]["propolis-workspace"]["args"]
        .as_array()
        .unwrap();
    let mut command = Command::new(EXE);
    command
        .env("PROPOLIS_WORKSPACE_SESSION_DIR", &p.sessions)
        .args(args.iter().map(|a| a.as_str().unwrap()));
    let reply = lines(
        &mut command,
        concat!(
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#,
            "\n",
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"propolis_run","arguments":{"op":"read","id":"@1"}}}"#
        ),
    );
    assert_eq!(
        reply[1]["result"]["structuredContent"]["content"],
        "Try mod 8."
    );
}

#[test]
fn independent_agents_share_records_and_can_resume_after_restart() {
    let p = Project::new();
    let root = p.run(&[
        "request",
        r#"{"op":"start","title":"Squares"}"#,
        "--agent",
        "first",
    ]);
    assert_eq!(root["agent"], "first");
    let id = root["id"].as_str().unwrap();
    let clients: Vec<_> = (0..4)
        .map(|i| {
            let q = json!({
                "op":"create", "root":id, "kind":"observation",
                "content":format!("square {i}"), "agent":format!("agent-{i}")
            });
            p.cli()
                .args(["--agent", "fallback", "request", &q.to_string()])
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap()
        })
        .collect();
    let mut ids = std::collections::HashSet::new();
    for (i, child) in clients.into_iter().enumerate() {
        let v = success_json(&child.wait_with_output().unwrap());
        assert_eq!(v["agent"], format!("agent-{i}"));
        assert_eq!(v["root"], id);
        assert!(ids.insert(v["id"].as_str().unwrap().to_owned()));
    }
    assert_eq!(p.run(&["stop"])["status"], "stopped");
    let read = p.run(&[
        "request",
        &json!({"op":"read","id":"@1","root":id}).to_string(),
    ]);
    assert_eq!(read["kind"], "document");
    assert_eq!(read["role"], "observation");
    assert!(read["content"].as_str().unwrap().starts_with("square "));
    assert_eq!(p.run(&["list"])["investigations"][0]["id"], id);
}

#[test]
fn doctor_reports_the_service_even_when_a_catalog_record_is_unreadable() {
    let p = Project::new();
    let q = json!({"op":"write","objective":"Large question","content":"x".repeat(10000)});
    p.run(&["request", &q.to_string()]);
    let objects = p.project.join(".propolis/objects");
    let blob = fs::read_dir(objects)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    fs::write(blob, b"corrupt test fixture").unwrap();
    assert!(!p.cli().arg("list").output().unwrap().status.success());
    assert_eq!(p.run(&["doctor"])["serviceRunning"], true);
}

#[test]
fn cancelling_mcp_long_poll_allows_request_id_reuse_and_keeps_service_available() {
    let p = Project::new();
    let root = p.run(&["request", r#"{"op":"start","title":"Notifications"}"#]);
    let id = root["id"].as_str().unwrap();
    let input = [
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}),
        json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"propolis_run",
            "arguments":{"op":"events","since":500,"root":id,"waitMs":10000}}}),
        json!({"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":2}}),
        json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"propolis_run",
            "arguments":{"op":"list"}}}),
    ]
    .iter()
    .map(Value::to_string)
    .collect::<Vec<_>>()
    .join("\n");
    let output = lines(p.cli().arg("mcp"), input);
    assert_eq!(output.len(), 2);
    assert_eq!(
        output[1]["result"]["structuredContent"]["investigations"][0]["id"],
        id
    );
    assert_eq!(p.run(&["list"])["investigations"][0]["id"], id);
}
