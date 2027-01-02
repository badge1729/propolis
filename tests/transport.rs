//! Exercise the shipping executable with a disposable project and a private
//! discovery directory. Never communicate with any user's live projects.
use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader, Write},
    path::PathBuf,
    process::{Child, Command, Output, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};
use uuid::Uuid;

const EXE: &str = env!("CARGO_BIN_EXE_propolis");

struct Project {
    _temp: tempfile::TempDir,
    exe: PathBuf,
    project: PathBuf,
    sessions: PathBuf,
}
impl Project {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().join("Proofs α β");
        fs::create_dir(&project).unwrap();
        Self {
            exe: PathBuf::from(EXE),
            project,
            sessions: temp.path().join("private sessions α"),
            _temp: temp,
        }
    }

    fn cli(&self) -> Command {
        let mut cmd = Command::new(&self.exe);
        cmd.env("PROPOLIS_NO_UI", "1")
            .env("PROPOLIS_WORKSPACE_SESSION_DIR", &self.sessions)
            .arg("--project")
            .arg(&self.project);
        if self.exe != std::path::Path::new(EXE) {
            cmd.env("USERPROFILE", self._temp.path())
                .env("HOME", self._temp.path());
        }
        cmd
    }
    fn run(&self, args: &[&str]) -> Value {
        let output = self.cli().args(args).output().unwrap();
        success_json(&output)
    }
    fn request(&self, request: Value) -> Value {
        self.run(&["request", &request.to_string()])
    }
    fn spawn_agent(&self, name: &str, request: Value) -> Child {
        let cwd = self._temp.path().join(name);
        fs::create_dir(&cwd).unwrap();
        self.cli()
            .current_dir(cwd)
            .args(["--agent", name, "request", &request.to_string()])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    }
    // The client waits for the result. Release the program by removing "ready".
    fn waiting_run(&self, root: &Value) -> Child {
        let mut child = self.spawn_agent(
            "long-run",
            json!({
                "op":"run", "root":root, "timeoutMs":30000, "waitMs":60000,
                "python":r#"from pathlib import Path
import time
ready = Path("ready")
ready.touch()
while ready.exists():
    time.sleep(0.01)
print("done")"#
            }),
        );
        let start = Instant::now();
        while !self.project.join("ready").exists() {
            if child.try_wait().unwrap().is_some() {
                panic!(
                    "program failed to start: {:?}",
                    child.wait_with_output().unwrap()
                );
            }
            assert!(
                start.elapsed() < Duration::from_secs(30),
                "program never started"
            );
            thread::sleep(Duration::from_millis(10));
        }
        child
    }
    fn marker_path(&self) -> PathBuf {
        let mut markers = fs::read_dir(&self.sessions)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "propolis"));
        let path = markers.next().expect("missing service marker");
        assert!(markers.next().is_none(), "multiple service markers");
        path
    }
    fn history_path(&self) -> PathBuf {
        let project = propolis::transport::project_path(&self.project).unwrap();
        fs::read_dir(&self.sessions)
            .unwrap()
            .map(|item| item.unwrap().path())
            .find(|p| {
                p.extension().is_some_and(|ext| ext == "projects")
                    && serde_json::from_slice::<Vec<PathBuf>>(&fs::read(p).unwrap())
                        .is_ok_and(|paths| paths.contains(&project))
            })
            .expect("missing project history")
    }
    fn instance(&self) -> Uuid {
        let marker: Value = serde_json::from_slice(&fs::read(self.marker_path()).unwrap()).unwrap();
        assert!(marker["api"].is_u64());
        assert_eq!(
            marker["project"],
            json!(propolis::transport::project_path(&self.project).unwrap())
        );
        assert!(marker.get("port").is_none());
        serde_json::from_value(marker["instance"].clone()).unwrap()
    }
    fn assert_no_channels(&self) {
        for item in fs::read_dir(&self.sessions).unwrap() {
            let path = item.unwrap().path();
            assert!(
                path.is_file()
                    && matches!(
                        path.extension().and_then(|ext| ext.to_str()),
                        Some("projects" | "lock")
                    ),
                "unexpected channel {path:?}"
            );
        }
    }
    fn reject(&self, args: &[&str]) {
        let output = self.cli().args(args).output().unwrap();
        assert!(!output.status.success(), "{args:?}");
        let reply: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(reply["status"], "error", "{reply}");
    }
    fn reject_second_service(&self) {
        // serve reports startup errors on stderr. A successful second owner
        // would print "listening" and never exit, so bound the wait.
        let mut next = Dialogue::start(self.cli().arg("serve"));
        assert!(matches!(
            next.replies.recv_timeout(Duration::from_secs(15)),
            Err(mpsc::RecvTimeoutError::Disconnected)
        ));
        assert!(!next.child.wait().unwrap().success());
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

// Agents can send an opening context before consuming any input. Drain
// stdout concurrently even when both directions exceed the pipe buffer.
struct Dialogue {
    child: Child,
    replies: mpsc::Receiver<std::io::Result<String>>,
}

impl Dialogue {
    fn start(command: &mut Command) -> Self {
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap();
        let stdout = child.stdout.take().unwrap();
        let (tx, replies) = mpsc::channel();
        thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        Self { child, replies }
    }

    fn read(&self) -> Value {
        let line = self
            .replies
            .recv_timeout(Duration::from_secs(15))
            .expect("waiting for the agent's first reply")
            .unwrap();
        serde_json::from_str(&line).unwrap()
    }

    fn finish(mut self, input: &[u8]) -> Vec<Value> {
        let mut stdin = self.child.stdin.take().unwrap();
        let input = input.to_vec();
        let (tx, written) = mpsc::channel();
        thread::spawn(move || {
            let _ = tx.send(stdin.write_all(&input));
        });
        let until = Instant::now() + Duration::from_secs(60);
        let remaining = || until.saturating_duration_since(Instant::now());
        while self.child.try_wait().unwrap().is_none() {
            assert!(Instant::now() < until, "stdio client did not exit");
            thread::sleep(Duration::from_millis(5));
        }
        assert!(self.child.wait().unwrap().success());
        written.recv_timeout(remaining()).unwrap().unwrap();
        let mut output = Vec::new();
        loop {
            match self.replies.recv_timeout(remaining()) {
                Ok(line) => output.push(serde_json::from_str(&line.unwrap()).unwrap()),
                Err(mpsc::RecvTimeoutError::Disconnected) => return output,
                Err(mpsc::RecvTimeoutError::Timeout) => panic!("stdio output remained open"),
            }
        }
    }
}

impl Drop for Dialogue {
    fn drop(&mut self) {
        if !matches!(self.child.try_wait(), Ok(Some(_))) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

fn lines(command: &mut Command, stdin: impl AsRef<[u8]>) -> Vec<Value> {
    Dialogue::start(command).finish(stdin.as_ref())
}

#[test]
fn inventory_distinguishes_saved_projects_without_restarting_services() {
    let p = Project::new();
    assert_eq!(p.run(&["sessions"])["sessions"], json!([]));
    assert!(!p.project.join(".propolis").exists());
    let first = p.run(&["open", "Question"]);
    assert_eq!(first["workspaceHint"], propolis::WORKSPACE_HINT);
    assert_eq!(first["writingHint"], propolis::WRITING_HINT);
    assert!(p.request(json!({})).get("writingHint").is_none());
    let second = p.run(&["open", "Different question"]);
    #[cfg(all(windows, target_arch = "x86_64"))]
    {
        assert_eq!(
            first["uiArgs"],
            json!(["ui", "--project", first["project"], "--root", first["root"]])
        );
        assert!(std::path::Path::new(first["executable"].as_str().unwrap()).is_file());
    }
    let instance = p.instance();
    let inventory = p.run(&["sessions"]);
    let projects = inventory["sessions"].as_array().unwrap();
    assert_eq!(projects.len(), 1);
    assert_eq!(projects[0]["project"], first["project"]);
    assert_eq!(projects[0]["status"], "running");
    assert_eq!(projects[0]["automatic"], true);
    assert_eq!(projects[0]["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(projects[0]["investigations"][0]["id"], second["root"]);
    assert_eq!(p.instance(), instance);
    p.run(&["stop"]);
    assert_eq!(p.run(&["sessions"])["sessions"], json!([]));
    let saved = p.run(&["sessions", "--recent"]);
    assert_eq!(saved["sessions"][0]["status"], "saved");
    assert_eq!(
        saved["sessions"][0]["investigations"],
        projects[0]["investigations"]
    );
    p.assert_no_channels();
}

#[cfg(windows)]
#[test]
fn explorer_and_an_agent_can_spell_the_same_installation_differently() {
    let mut p = Project::new();
    let bin = p._temp.path().join("Application");
    fs::create_dir(&bin).unwrap();
    p.exe = bin.join("propolis.exe");
    fs::copy(EXE, &p.exe).unwrap();
    let root = p.run(&["open", "Shared"])["root"].clone();
    let owner = p.instance();
    let alternate = p._temp.path().join("application");
    if !alternate.is_dir() {
        return;
    } // Case-sensitive filesystem.
    p.exe = alternate.join("propolis.exe");
    p.project = p._temp.path().join("proofs α β");
    let inventory = p.run(&["sessions"]);
    assert_eq!(inventory["sessions"][0]["investigations"][0]["id"], root);
    assert_eq!(p.run(&["open", "Shared"])["root"], root);
    assert_eq!(p.instance(), owner);
    p.run(&["stop"]);
    p.run(&["open", "Shared"]);
    assert_eq!(
        p.run(&["sessions", "--recent"])["sessions"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

// A trailing byte changes the checksum without changing the test client's
// behavior. Do not modify signed Mach-O images on Apple platforms.
#[cfg(any(windows, target_os = "linux"))]
fn rollback_pair() -> (Project, PathBuf, PathBuf) {
    let mut p = Project::new();
    let dir = p._temp.path().join("test installation");
    fs::create_dir(&dir).unwrap();
    p.exe = dir.join(format!("propolis{}", std::env::consts::EXE_SUFFIX));
    fs::copy(EXE, &p.exe).unwrap();
    let previous = dir.join(".propolis.previous");
    fs::copy(&p.exe, &previous).unwrap();
    fs::OpenOptions::new()
        .append(true)
        .open(&previous)
        .unwrap()
        .write_all(b"1")
        .unwrap();
    let skill = p._temp.path().join(".agents/skills/propolis");
    fs::create_dir_all(&skill).unwrap();
    fs::write(
        skill.join("SKILL.md"),
        include_str!("fixtures/skill-v0.4.0.md"),
    )
    .unwrap();
    (p, dir, previous)
}

#[cfg(any(windows, target_os = "linux"))]
fn hash(path: &std::path::Path) -> String {
    use sha2::{Digest, Sha256};
    let mut digest = Sha256::new();
    std::io::copy(&mut fs::File::open(path).unwrap(), &mut digest).unwrap();
    hex::encode(digest.finalize())
}

#[cfg(any(windows, target_os = "linux"))]
#[test]
fn pinned_and_tracking_mcp_sessions_block_rollback() {
    let (p, dir, previous) = rollback_pair();
    let before = hash(&p.exe);
    fs::write(
        dir.join(".propolis.rollback"),
        format!("{} {before}", hash(&previous)),
    )
    .unwrap();
    for policy in ["latest", "pinned"] {
        fs::write(dir.join(".propolis-channel"), policy).unwrap();
        let mut stream = Dialogue::start(p.cli().arg("mcp"));
        writeln!(
            stream.child.stdin.as_mut().unwrap(),
            "{}",
            json!({"jsonrpc":"2.0","id":1,"method":"initialize"})
        )
        .unwrap();
        assert!(stream.read()["result"].is_object());
        let refused = p.cli().args(["update", "--rollback"]).output().unwrap();
        assert!(!refused.status.success());
        assert!(String::from_utf8_lossy(&refused.stdout).contains("Another session"));
        assert_eq!(
            fs::read_to_string(dir.join(".propolis-channel")).unwrap(),
            policy
        );
        assert_eq!(hash(&p.exe), before);
        stream.finish(b"");
    }
    assert_eq!(p.run(&["update", "--rollback"])["status"], "rolled-back");
}

#[cfg(windows)]
#[test]
fn failed_rollback_preserves_policy_and_retry() {
    use std::os::windows::fs::OpenOptionsExt;
    let (p, dir, previous) = rollback_pair();
    let before = hash(&p.exe);
    fs::write(
        dir.join(".propolis.rollback"),
        format!("{} {before}", hash(&previous)),
    )
    .unwrap();
    fs::write(dir.join(".propolis-channel"), "latest").unwrap();
    let lock = fs::OpenOptions::new()
        .read(true)
        .share_mode(3)
        .open(&p.exe)
        .unwrap();
    p.reject(&["update", "--rollback"]);
    drop(lock);
    assert_eq!(hash(&p.exe), before);
    assert_eq!(
        fs::read_to_string(dir.join(".propolis-channel")).unwrap(),
        "latest"
    );
    assert_eq!(p.run(&["update", "--rollback"])["status"], "rolled-back");
}

#[cfg(any(windows, target_os = "linux"))]
#[test]
fn retrying_an_interrupted_rollback_completes_only_the_committed_switch() {
    let (p, dir, previous) = rollback_pair();
    let (before, after) = (hash(&previous), hash(&p.exe));
    let incoming = dir.join(".propolis.previous.tmp");
    let pending = dir.join(".propolis.rollback.tmp");
    let receipt = dir.join(".propolis.rollback");
    // The executable has switched. The prior receipt and backup are still
    // present and the outgoing executable awaits promotion to the new backup.
    fs::rename(&previous, &incoming).unwrap();
    fs::copy(&p.exe, &previous).unwrap();
    fs::write(&receipt, format!("{after} {before}")).unwrap();
    fs::write(&pending, format!("{before} {after}")).unwrap();
    let result = p.run(&["update", "--rollback"]);
    assert_eq!(result["status"], "recovered", "{result}");
    assert_eq!(result["skills"]["codex"], "refreshed");
    assert_eq!(hash(&p.exe), after);
    assert_eq!(hash(&previous), before);
    assert_eq!(
        fs::read_to_string(receipt).unwrap(),
        format!("{before} {after}")
    );
    assert!(!incoming.exists() && !pending.exists());
}

#[cfg(any(windows, target_os = "linux"))]
#[test]
fn offline_rollback_protects_busy_work_and_retires_only_its_own_services() {
    let (p, dir, previous) = rollback_pair();
    let (before, after) = (hash(&p.exe), hash(&previous));
    fs::write(dir.join(".propolis.rollback"), format!("{after} {before}")).unwrap();

    // Share the same private session directory with another installation.
    let mut other = Project::new();
    other.sessions.clone_from(&p.sessions);
    let unrelated = other.run(&["open", "Unrelated"]);
    let root = p.run(&["open", "Personal"])["root"].clone();
    let mut idle = Project::new();
    idle.exe.clone_from(&p.exe);
    idle.sessions.clone_from(&p.sessions);
    idle.run(&["open", "Idle"]);
    let update = ["update", "--rollback"];
    // A different agent host sees no projects, yet it would replace the
    // same executable. It must refuse activation without signalling either
    // owner, even if the local startup gate and recent list are unrelated.
    let mut hidden = Project::new();
    hidden.exe.clone_from(&p.exe);
    assert_eq!(hidden.run(&["sessions"])["sessions"], json!([]));
    let refused = hidden.cli().args(update).output().unwrap();
    assert!(!refused.status.success());
    let reply: Value = serde_json::from_slice(&refused.stdout).unwrap();
    assert!(
        reply["error"].as_str().unwrap().contains("Another session"),
        "{reply}"
    );
    assert_eq!(hash(&p.exe), before);
    assert_eq!(hash(&previous), after);
    assert_eq!(p.run(&["list"])["investigations"][0]["id"], root);
    let slow = p.waiting_run(&root);
    // A missing history entry must not hide the busy owner from the updater.
    fs::write(p.history_path(), "[]").unwrap();
    p.reject(&update);
    assert_eq!(hash(&p.exe), before);
    assert_eq!(
        p.run(&["sessions"])["sessions"].as_array().unwrap().len(),
        2
    );
    fs::remove_file(p.project.join("ready")).unwrap();
    let done = success_json(&slow.wait_with_output().unwrap());
    assert_eq!(done["result"]["output"].as_str().unwrap().trim(), "done");
    let skills = p._temp.path().join(".agents/skills/propolis");
    let result = p.run(&update);
    assert_eq!(
        fs::read_to_string(dir.join(".propolis-channel")).unwrap(),
        "pinned"
    );
    assert_eq!(result["skills"]["codex"], "refreshed");
    assert_eq!(
        fs::read_to_string(skills.join("SKILL.md")).unwrap(),
        include_str!("../plugins/propolis/skills/propolis/SKILL.md").replace("\r\n", "\n")
    );
    assert!(!p._temp.path().join(".claude").exists());
    assert_eq!(result["status"], "rolled-back");
    assert_eq!(result["drained"].as_array().unwrap().len(), 2);
    assert_eq!(hash(&p.exe), after);
    assert_eq!(hash(&previous), before);
    assert_eq!(p.run(&["sessions"])["sessions"], json!([]));
    assert_eq!(
        other.run(&["sessions"])["sessions"][0]["investigations"][0]["id"],
        unrelated["root"]
    );
    assert_eq!(p.run(&["open", "Personal"])["root"], root);
    let saved = p.request(json!({"op":"read","id":done["id"]}));
    assert_eq!(saved["result"], done["result"]);
}

#[test]
fn titled_agent_starts_once_and_refuses_ambiguous_work() {
    let mut p = Project::new();
    p.project.push("fresh");
    let write = r#"{"op":"write","content":"Test the boundary."}"#;
    let replies = lines(p.cli().args(["agent", "Case X", "--agent", "Ada"]), write);
    assert_eq!(replies.len(), 2);
    let root = replies[0]["root"].as_str().unwrap();
    assert_eq!(replies[1]["root"], root);
    assert_eq!(replies[1]["agent"], "Ada");
    assert_eq!(replies[1]["id"], "@1");
    for title in ["case x", "Case   X?", "CASE X？"] {
        let conflict = p.cli().args(["agent", title]).output().unwrap();
        assert!(!conflict.status.success());
        let reply: Value = serde_json::from_slice(&conflict.stdout).unwrap();
        assert!(reply["error"].as_str().unwrap().contains(root));
    }
    assert_eq!(p.run(&["list"])["total"], 1);
    let other = p.run(&["open", "Case x", "--distinct"]);
    assert_ne!(other["root"], root);
    assert_eq!(
        p.run(&["open", "Case x", "--distinct"])["root"],
        other["root"]
    );
    assert_eq!(p.run(&["open", "--root", root])["root"], root);
    p.run(&["stop"]);
    let second = lines(
        p.cli().args(["agent", "Case X"]),
        r#"{"op":"read","id":"@1"}"#,
    );
    assert_eq!(second[0]["root"], root);
    assert_eq!(second[1]["content"], "Test the boundary.");
    assert_eq!(p.run(&["list"])["total"], 2);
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
    assert_eq!(
        first["project"],
        json!(propolis::transport::project_path(&p.project).unwrap())
    );
    let root = first["root"].as_str().unwrap();
    assert_ne!(p.run(&["open", "A separate project"])["root"], root);
    let mut agent = Command::new(EXE);
    agent
        .env("PROPOLIS_NO_UI", "1")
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
        r#"{"op":"write","area":"Parity","content":"Find an even factor."}"#,
    );
    assert_eq!(replies[0]["root"], root);
    assert_eq!(replies[0]["agent"], "planner");
    p.run(&["stop"]);
    let second = p.run(&["open", "Odd squares"]);
    assert_eq!(second["root"], root);
    assert_eq!(second["areas"][0]["records"], 1);
    let read = p.run(&["request", "--root", root, r#"{"op":"read","id":"@1"}"#]);
    assert_eq!(read["content"], "Find an even factor.");
    assert_eq!(
        p.run(&["open"])["investigations"].as_array().unwrap().len(),
        2
    );
}

#[test]
fn finalize_checks_the_selected_objective_and_revision_before_queueing() {
    let p = Project::new();
    let opened = p.request(json!({"op":"open","objective":"Identity","formal":"True"}));
    let root = opened["root"].as_str().unwrap();
    p.request(json!({"op":"write","formal":"1 = 1"}));
    p.request(json!({"op":"write","proves":"@1","lean":"rfl"}));
    p.request(json!({"op":"write","proves":root,"requires":["@1"],"lean":"intro h\ntrivial"}));
    p.request(json!({"op":"write","refutes":root,"requires":["@1"],"lean":"intro h"}));
    p.request(json!({"op":"write","proves":root,"lean":"trivial"}));
    p.request(json!({"op":"write","id":"@5","revision":1,"title":"Final proof"}));
    for id in ["@1", "@2", "@3", "@4"] {
        p.reject(&["finalize", id]);
    }
    p.reject(&["finalize", "@5", "--revision", "1"]);
    p.reject(&["--memory", "finalize", "@5"]);
    p.request(json!({"op":"write","lean":"def answer := 1"}));
    p.request(json!({"op":"write","proves":root,"uses":["@6"],"lean":"trivial"}));
    p.request(json!({"op":"write","id":"@6","revision":1,"lean":"def answer := 2"}));
    p.reject(&["finalize", "@7"]);
    let other = p.run(&["open", "Another investigation"]);
    p.reject(&["finalize", "@5"]);
    p.reject(&["finalize", "@5", "--root", other["root"].as_str().unwrap()]);
    assert_eq!(
        p.request(json!({"op":"jobs","root":root}))["jobs"],
        json!([])
    );
    assert!(!p.project.join("dist").exists());
}

#[test]
#[ignore = "requires the pinned Lean toolchain"]
fn finalize_a_refutation_of_a_question_first_opened_in_prose() {
    let p = Project::new();
    let opening = p.request(json!({"op":"open","objective":"Is every natural number zero?"}));
    let root = &opening["root"];
    p.request(json!({"op":"write","id":root,"revision":1,"formal":"∀ n : Nat, n = 0"}));
    let proof = p.request(json!({
        "op":"check","refutes":{"id":root,"revision":2},"name":"not_all_zero",
        "lean":"intro h\nexact Nat.one_ne_zero (h 1)","waitMs":120000
    }));
    assert_eq!(proof["status"], "refuted", "{proof}");
    let pending = p.request(json!({}));
    assert_eq!(pending["status"], "open");
    assert!(pending["solutions"].is_null());
    assert_eq!(pending["finishRequest"], proof["finishRequest"]);
    let done = p.request(pending["finishRequest"].clone());
    assert_eq!(done["status"], "finalized");
    assert_eq!(done["verdict"], "refuted");
    assert_eq!(done["verification"]["direction"], "refutes");
    assert_eq!(
        done["verification"]["objectiveStatus"],
        "firstFormalization"
    );
    let receipt: Value =
        serde_json::from_slice(&fs::read(done["receipt"].as_str().unwrap()).unwrap()).unwrap();
    assert_eq!(receipt["status"], "refuted");
    assert!(
        fs::read_to_string(done["file"].as_str().unwrap())
            .unwrap()
            .contains("not_all_zero")
    );
    let resolved = p.request(json!({}));
    assert_eq!(resolved["status"], "refuted");
    assert_eq!(resolved["solutions"][0]["status"], "refuted");
    assert!(resolved.get("finishRequest").is_none());
    let frame = p.request(json!({"op":"snapshot"}));
    let goal = frame["records"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["id"] == *root)
        .unwrap();
    assert_eq!(goal["status"], "refuted");
    assert_eq!(goal["proofs"], json!(["@1"]));
    p.run(&["stop"]);
    let reopened = p.request(json!({}));
    assert_eq!(reopened["status"], "open");
    assert_eq!(reopened["finishRequest"], pending["finishRequest"]);
    assert!(reopened["solutions"].is_null());
}

#[test]
#[ignore = "requires the pinned Lean toolchain"]
fn finalize_certifies_the_exact_file_with_transitive_lean_inputs() {
    use sha2::{Digest, Sha256};

    let p = Project::new();
    let opened = p.request(json!({
        "op":"open","objective":"Adding zero","formal":"∀ n : Nat, n + 0 = n"
    }));
    let root = opened["root"].as_str().unwrap();
    p.request(json!({"op":"write","lean":"import Std\ndef step (n : Nat) := n + 0"}));
    p.request(json!({"op":"write","formal":"∀ n : Nat, step n = n","uses":["@1"]}));
    p.request(json!({"op":"write","name":"step_eq","proves":"@2","lean":"intro n\nrfl"}));
    p.request(
        json!({"op":"write","lean":"theorem unused_step : step 0 = 0 := by rfl","uses":["@1"]}),
    );
    p.request(json!({
        "op":"write","name":"adding_zero","proves":root,"uses":["@3","@4"],
        "lean":"intro n\nexact step_eq n"
    }));
    p.run(&["open", "Another investigation"]);
    p.run(&["stop"]);
    let before = propolis::lean::fingerprint(&p.project).unwrap();
    let done = p.run(&["finalize", "@5", "--root", root, "--revision", "1"]);
    assert_eq!(done["status"], "finalized");
    assert_eq!(done["verdict"], "replayed");
    let resolved = p.request(json!({"root":root}));
    assert_eq!(resolved["status"], "replayed");
    assert_eq!(resolved["solutions"][0]["id"], "@5");
    assert_eq!(done["verification"]["freshReplay"], true);
    assert_eq!(done["verification"]["target"], root);
    assert_eq!(propolis::lean::fingerprint(&p.project).unwrap(), before);

    let source = fs::read_to_string(done["file"].as_str().unwrap()).unwrap();
    assert!(source.contains("import Std"));
    assert!(source.contains("def step"));
    assert!(source.contains("theorem step_eq"));
    assert!(source.contains("theorem unused_step"));
    assert!(source.contains("theorem adding_zero"));
    assert_eq!(
        done["verification"]["sourceHash"],
        hex::encode(Sha256::digest(source.as_bytes()))
    );
    let receipt: Value =
        serde_json::from_slice(&fs::read(done["receipt"].as_str().unwrap()).unwrap()).unwrap();
    let mut export = p.request(json!({"op":"export","root":root,"id":"@5","revision":1}));
    assert_eq!(
        export.as_object_mut().unwrap().remove("source").unwrap(),
        source
    );
    assert_eq!(receipt, export);
    assert_eq!(receipt["inputs"][0]["id"], "@1");
    assert_eq!(receipt["inputs"][1]["id"], "@3");
    assert_eq!(receipt["inputs"][2]["id"], "@4");

    // The exported file includes all supplied helpers. The map follows only
    // the theorem's references, including the definition in step_eq's type.
    let trace = &receipt["proofTrace"];
    assert_eq!(trace["complete"], true, "{trace}");
    assert_eq!(
        trace["subject"],
        json!({"id":"@5","root":root,"revision":1,"version":1})
    );
    assert_eq!(trace["target"]["id"], root);
    assert_eq!(trace["target"]["rel"], "proves");
    let read = p.request(json!({"op":"read","root":root,"id":"@5","detail":true}));
    assert_eq!(read["check"]["proofTrace"], *trace);
    let brief = p.request(json!({"op":"read","root":root,"id":"@5"}));
    assert!(brief["check"].get("proofTrace").is_none());
    assert_eq!(
        trace["inputs"],
        json!([receipt["inputs"][0], receipt["inputs"][1]])
    );
    assert_eq!(trace["edges"], json!([["@5", "@3"], ["@3", "@1"]]));
    let proof = || {
        let frame = p.request(json!({"op":"snapshot","root":root}));
        frame["records"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["id"] == "@5")
            .unwrap()
            .clone()
    };
    p.request(json!({"op":"write","root":root,"id":"@1","revision":1,"title":"New label"}));
    let compact = p.request(json!({"op":"snapshot","root":root,"compact":true}));
    assert!(
        compact["records"]
            .as_array()
            .unwrap()
            .iter()
            .all(|row| row.get("proofTrace").is_none())
    );
    let checked = proof();
    assert_eq!(checked["certified"], true);
    assert_eq!(checked["proofTrace"]["edges"], trace["edges"]);
    assert_eq!(checked["proofTrace"]["complete"], true);
    assert_eq!(checked["proofTrace"]["inputs"][0]["revision"], 1);
    p.run(&["stop"]);
    let historical = proof();
    assert_eq!(historical["previouslyChecked"], true);
    assert_ne!(historical["certified"], true);
    assert_eq!(historical["proofTrace"]["historical"], true);
    assert_eq!(historical["proofTrace"]["edges"], trace["edges"]);
    let detail = p.request(
        json!({"op":"read","root":root,"id":"@5","detail":true,"revision":historical["revision"]}),
    );
    assert_eq!(detail["proofTrace"], historical["proofTrace"]);
    p.request(json!({"op":"write","root":root,"id":"@1","revision":2,"lean":"def step (n : Nat) := n + 1"}));
    let stale = proof();
    assert_eq!(stale["stale"], true);
    assert_ne!(stale["certified"], true);
    assert!(stale.get("proofTrace").is_none());
}

#[test]
fn getting_started_walkthrough_recovers_the_research_area() {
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
        p.cli().args([
            "agent",
            "Odd squares modulo eight",
            "--memory",
            "--agent",
            "planner",
        ]),
        walkthrough,
    );
    assert_eq!(replies.len(), 1 + walkthrough.lines().count());
    for reply in &replies {
        assert_ne!(reply["status"], "error", "{reply}");
    }
    let resume = replies.last().unwrap();
    assert_eq!(resume["areas"][0]["area"], "Parity");
    assert_eq!(resume["areas"][0]["records"], 2);
    assert_eq!(replies[1]["agent"], "planner");
    assert_eq!(replies[2]["links"][0]["id"], replies[1]["id"]);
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

#[cfg(windows)]
#[test]
fn inherited_windows_registry_permissions_are_never_adopted() {
    let mut p = Project::new();
    fs::create_dir(&p.sessions).unwrap();
    let output = p.cli().arg("sessions").output().unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).contains("owner-only"));
    assert_eq!(fs::read_dir(&p.sessions).unwrap().count(), 0);
    p.sessions = p.sessions.join("private");
    assert_eq!(p.run(&["sessions"])["sessions"], json!([]));
    assert_eq!(p.run(&["sessions"])["sessions"], json!([]));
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
    fs::create_dir(&path).unwrap();
    let relative = Command::new(EXE)
        .current_dir(&path)
        .env("PROPOLIS_WORKSPACE_SESSION_DIR", &p.sessions)
        .args(["open", "Question", "--project", "new"])
        .output()
        .unwrap();
    assert!(!relative.status.success());
    assert!(!path.join("new").exists());
    let report = Command::new(EXE)
        .arg("--project")
        .arg(&path)
        .arg("doctor")
        .output()
        .unwrap();
    assert!(!report.status.success());
    let message: Value = serde_json::from_slice(&report.stdout).unwrap();
    assert!(message["error"].is_string());
    assert!(!path.join(".propolis").exists());
}

#[cfg(unix)]
#[test]
fn non_unicode_executable_paths_fail_before_persistent_writes() {
    use std::{ffi::OsStr, os::unix::ffi::OsStrExt};
    let mut p = Project::new();
    let mut owner = p.cli();
    p.exe = p._temp.path().join(OsStr::from_bytes(b"propolis\xff"));
    fs::copy(EXE, &p.exe).unwrap();
    assert_eq!(p.run(&["list", "--memory"])["investigations"], json!([]));
    p.reject(&["open", "Question"]);
    assert!(!p.project.join(".propolis").exists());
    p.reject(&["list"]);
    assert!(!p.project.join(".propolis").exists());
    // A client that can attach to an existing service never publishes itself.
    success(&owner.arg("list").output().unwrap());
    assert_eq!(p.run(&["list"])["investigations"], json!([]));
}

#[test]
fn init_respects_the_existing_pin_and_agent_recovers_from_bad_input() {
    let p = Project::new();
    assert_eq!(p.run(&["init"])["created"], json!(["lean-toolchain"]));
    let pin = p.project.join("lean-toolchain");
    fs::write(&pin, "--help").unwrap();
    assert!(!p.cli().arg("init").output().unwrap().status.success());
    assert_eq!(fs::read_to_string(&pin).unwrap(), "--help");
    fs::write(&pin, "custom-version").unwrap();
    assert_eq!(p.run(&["init"])["created"], json!([]));
    assert_eq!(fs::read_to_string(&pin).unwrap(), "custom-version");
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
    let server = &config["mcpServers"]["propolis"];
    let mut command = Command::new(server["command"].as_str().unwrap());
    command.env("PROPOLIS_NO_UI", "1");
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
    assert!(
        by_id(json!(2))["result"]["instructions"]
            .as_str()
            .unwrap()
            .contains(propolis::WRITING_HINT)
    );
    assert!(
        by_id(json!(2))["result"]["instructions"]
            .as_str()
            .unwrap()
            .starts_with(propolis::WORKSPACE_HINT)
    );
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
fn concurrent_mcp_edits_have_one_durable_winner_and_return_every_conflict() {
    let p = Project::new();
    let root = p.run(&["open", "Concurrent edits"])["root"].clone();
    p.request(json!({"op":"write","root":root,"content":"Base case"}));
    let mut input = vec![json!({"jsonrpc":"2.0","id":0,"method":"initialize"})];
    for id in 1..=8 {
        input.push(json!({"jsonrpc":"2.0","id":id,"method":"tools/call",
        "params":{"name":"propolis_run","arguments":{
            "op":"write","root":root,"id":"@1","revision":1,
            "agent":format!("agent-{id}"),"content":format!("Case {id}")
        }}}));
    }
    let stream = input
        .iter()
        .map(Value::to_string)
        .collect::<Vec<_>>()
        .join("\n");
    let replies = lines(p.cli().arg("mcp"), stream);
    assert_eq!(replies.len(), input.len());
    let mut winner = None;
    for id in 1..=8 {
        let reply = replies.iter().find(|v| v["id"] == id).unwrap();
        let row = &reply["result"]["structuredContent"];
        if reply["result"]["isError"] == true {
            assert!(row["error"].as_str().unwrap().contains("revision"), "{row}");
        } else {
            assert_eq!(row["revision"], 2);
            assert!(winner.replace(id).is_none());
        }
    }
    let winner = winner.unwrap();
    p.run(&["stop"]);
    let saved = p.request(json!({"op":"read","root":root,"id":"@1"}));
    assert_eq!(saved["revision"], 2);
    assert_eq!(saved["agent"], format!("agent-{winner}"));
    assert_eq!(saved["content"], format!("Case {winner}"));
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
    let instance = p.instance();
    assert_eq!(p.run(&["list"])["investigations"], json!([]));
    let health = p.run(&["doctor"]);
    assert_eq!(health["serviceRunning"], true);
    assert_eq!(health["catalogReadable"], true);
    assert_eq!(p.instance(), instance);
    assert_eq!(p.run(&["stop"])["status"], "stopped");
    p.assert_no_channels();
    assert_eq!(p.run(&["stop"])["status"], "stopped");
}

#[test]
fn stopping_during_a_wait_preserves_the_committed_job_across_restart() {
    let p = Project::new();
    let root = p.run(&["open", "Graceful retirement"])["root"].clone();
    let before = p.instance();
    let client = p.waiting_run(&root);
    assert_eq!(p.run(&["stop"])["status"], "stopped");
    p.assert_no_channels();
    let jobs = p.request(json!({"op":"jobs","root":root}));
    assert_ne!(p.instance(), before);
    let receipt = success_json(&client.wait_with_output().unwrap());
    assert_eq!(jobs["jobs"].as_array().unwrap().len(), 1, "{jobs}");
    assert_eq!(jobs["jobs"][0]["status"], "cancelled", "{jobs}");
    assert_eq!(jobs["jobs"][0]["id"], receipt["job"]["id"], "{receipt}");
}

#[test]
fn foreground_service_detects_conflicts_and_can_be_restarted_after_a_crash() {
    let p = Project::new();
    let mut server = Dialogue::start(p.cli().arg("serve"));
    assert_eq!(server.read()["status"], "listening");
    p.reject_second_service();
    let root = p.run(&["open", "Recover me"])["root"].clone();
    let before = p.instance();
    let mut client = p.waiting_run(&root);
    server.child.kill().unwrap();
    server.child.wait().unwrap();
    fs::remove_file(p.project.join("ready")).unwrap();
    let start = Instant::now();
    while client.try_wait().unwrap().is_none() {
        if start.elapsed() > Duration::from_secs(10) {
            let _ = client.kill();
            let _ = client.wait();
            panic!("client kept waiting after the service died");
        }
        thread::sleep(Duration::from_millis(10));
    }
    let failed = client.wait_with_output().unwrap();
    assert!(!failed.status.success(), "{failed:?}");
    let reply: Value = serde_json::from_slice(&failed.stdout).unwrap();
    assert_eq!(reply["status"], "error");
    assert_eq!(p.run(&["list"])["investigations"][0]["id"], root);
    assert_ne!(p.instance(), before);
    let jobs = p.request(json!({"op":"jobs","root":root}));
    assert_eq!(jobs["jobs"].as_array().unwrap().len(), 1, "{jobs}");
    assert_eq!(jobs["jobs"][0]["status"], "interrupted");
    assert_eq!(p.run(&["stop"])["status"], "stopped");
    p.assert_no_channels();
}

#[test]
#[cfg(unix)]
fn replacing_a_live_project_path_cannot_redirect_an_edit() {
    let p = Project::new();
    let root = p.run(&["open", "Original"])["root"].clone();
    let owner = p.instance();
    let moved = p.project.with_file_name("moved");
    fs::rename(&p.project, &moved).unwrap();
    fs::create_dir(&p.project).unwrap();
    p.reject(&["request", r#"{"op":"write","content":"wrong project"}"#]);
    p.reject_second_service();
    assert_eq!(p.instance(), owner);
    fs::rename(&p.project, p.project.with_file_name("replacement")).unwrap();
    fs::rename(moved, &p.project).unwrap();
    assert_eq!(
        p.request(json!({"op":"write","root":root,"content":"first"}))["id"],
        "@1"
    );
}

#[test]
fn a_different_registry_cannot_take_over_a_running_project() {
    let p = Project::new();
    let root = p.run(&["open", "One writer"])["root"].clone();
    let instance = p.instance();
    let mut other = Project::new();
    other.project.clone_from(&p.project);
    let attempt = other
        .cli()
        .args(["request", r#"{"op":"write","content":"unintended"}"#])
        .output()
        .unwrap();
    assert!(!attempt.status.success());
    let reply: Value = serde_json::from_slice(&attempt.stdout).unwrap();
    assert!(
        reply["error"]
            .as_str()
            .unwrap()
            .contains("private session directory"),
        "{reply}"
    );
    other.reject(&["stop"]);
    assert_eq!(p.instance(), instance);
    let first = p.request(json!({"op":"write","root":root,"content":"first"}));
    assert_eq!(first["id"], "@1");

    assert_eq!(p.run(&["stop"])["status"], "stopped");
    let read = other.request(json!({"op":"read","root":root,"id":"@1"}));
    assert_eq!(read["content"], "first");
    assert_ne!(other.instance(), instance);
}

#[cfg(windows)]
#[test]
fn deep_unicode_projects_can_archive_and_resume() {
    let mut p = Project::new();
    // Exercise both Win32's normal path limit and the default SQLite VFS's
    // separate UTF-8 limit. No component exceeds the NTFS filename limit.
    let part = "研究".repeat(64);
    let base = p._temp.path().join(&part).join(&part).join(&part);
    fs::create_dir_all(&base).unwrap();
    p.project = base.join("project");
    p.sessions = base.join("sessions");
    let root = p.run(&["open", "Deep project"])["root"].clone();
    let row = p.request(json!({"op":"write","root":root,"content":"Still here"}));
    let archive = base.join("snapshot.prop");
    let archive = archive.to_str().unwrap();
    let restored = base.join("restored");
    let pack = p
        .cli()
        .env("TMP", &base)
        .args(["pack", "--output", archive])
        .output()
        .unwrap();
    assert_eq!(success_json(&pack)["revisions"], 2);
    assert_eq!(p.run(&["inspect", archive])["revisions"], 2);
    p.run(&["stop"]);
    p.run(&["restore", archive, restored.to_str().unwrap()]);
    p.project = restored;
    let saved = p.request(json!({"op":"read","root":root,"id":row["id"]}));
    assert_eq!(saved["content"], "Still here");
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
    let switch = lines(
        p.cli().args(["agent", "--root", root]),
        concat!(
            r#"{"op":"open","objective":"Bounds"}"#,
            "\n{}\n",
            r#"{"op":"start","title":"Bounds"}"#,
            "\n{}"
        ),
    );
    assert_eq!(switch[0]["root"], second["root"]);
    assert_eq!(switch[1]["root"], root);
    assert_eq!(switch[2]["id"], second["root"]);
    assert_eq!(switch[3]["root"], root);
    assert_eq!(
        p.run(&["status"])["investigations"]
            .as_array()
            .unwrap()
            .len(),
        2
    );

    let config = p.run(&["config", "--root", root, "--agent", "bob"]);
    let args = config["mcpServers"]["propolis"]["args"].as_array().unwrap();
    let mut command = Command::new(EXE);
    command
        .env("PROPOLIS_NO_UI", "1")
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
fn agents_in_separate_directories_share_results_while_a_program_is_running() {
    let p = Project::new();
    let root = p.run(&["open", "Concurrent experiments"])["root"].clone();
    let instance = p.instance();
    let mut slow = p.waiting_run(&root);
    let quick = p.spawn_agent(
        "short-run",
        json!({"op":"run","root":root,"python":"print(6 * 7)"}),
    );
    let result = success_json(&quick.wait_with_output().unwrap());
    assert_eq!(result["result"]["output"].as_str().unwrap().trim(), "42");
    let clients: Vec<_> = (0..8)
        .map(|i| {
            let writer = p.spawn_agent(
                &format!("writer-{i}"),
                json!({"op":"write","root":root,"content":format!("note {i}")}),
            );
            let reader = p.spawn_agent(
                &format!("reader-{i}"),
                json!({"op":"read","root":root,"id":result["id"]}),
            );
            (writer, reader)
        })
        .collect();
    for (i, (writer, reader)) in clients.into_iter().enumerate() {
        let note = success_json(&writer.wait_with_output().unwrap());
        let read = success_json(&reader.wait_with_output().unwrap());
        assert_eq!(read["result"], result["result"]);
        assert_eq!(note["agent"], format!("writer-{i}"));
        let shared = p.request(json!({"op":"read","root":root,"id":note["id"]}));
        assert_eq!(shared["content"], format!("note {i}"));
    }
    assert_eq!(p.instance(), instance);
    assert!(slow.try_wait().unwrap().is_none());
    fs::remove_file(p.project.join("ready")).unwrap();
    let finished = success_json(&slow.wait_with_output().unwrap());
    assert_eq!(
        finished["result"]["output"].as_str().unwrap().trim(),
        "done"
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
    assert!(read.get("role").is_none());
    assert!(read["content"].as_str().unwrap().starts_with("square "));
    assert_eq!(p.run(&["list"])["investigations"][0]["id"], id);
}

#[test]
fn recovery_files_keep_commands_in_the_nearest_project() {
    let p = Project::new();
    fs::write(p.project.join("lean-toolchain"), "parent").unwrap();
    let nested = p.project.join("nested");
    let home = nested.join(".propolis");
    let notes = nested.join("notes");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir(&notes).unwrap();
    let wal = home.join("workspace.sqlite3-wal");
    fs::write(&wal, b"recovery").unwrap();
    let output = Command::new(EXE)
        .env("PROPOLIS_NO_UI", "1")
        .env("PROPOLIS_WORKSPACE_SESSION_DIR", &p.sessions)
        .current_dir(&notes)
        .arg("doctor")
        .output()
        .unwrap();
    let report = success_json(&output);
    assert_eq!(
        report["project"],
        json!(propolis::transport::project_path(&nested).unwrap())
    );
    assert!(
        report["findings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["code"] == "database")
    );
    assert_eq!(fs::read(wal).unwrap(), b"recovery");
    assert!(!home.join("workspace.sqlite3").exists());
}

#[cfg(unix)]
#[test]
fn dangling_workspace_link_never_redirects_writes_to_the_parent() {
    let p = Project::new();
    fs::write(p.project.join("lean-toolchain"), "parent").unwrap();
    let nested = p.project.join("nested");
    fs::create_dir(&nested).unwrap();
    std::os::unix::fs::symlink("missing", nested.join(".propolis")).unwrap();
    let result = Command::new(EXE)
        .env("PROPOLIS_NO_UI", "1")
        .env("PROPOLIS_WORKSPACE_SESSION_DIR", &p.sessions)
        .current_dir(&nested)
        .args(["open", "Never write this to parent"])
        .output()
        .unwrap();
    assert!(!result.status.success());
    assert!(!p.project.join(".propolis").exists());
    assert!(!nested.join("missing").exists());
}

#[test]
fn doctor_reports_the_service_even_when_a_catalog_record_is_unreadable() {
    let p = Project::new();
    let q = json!({"op":"write","objective":"Large question","content":"x".repeat(10000)});
    let root = p.run(&["request", &q.to_string()])["root"].clone();
    let db = rusqlite::Connection::open(p.project.join(".propolis/workspace.sqlite3")).unwrap();
    db.execute(
        "UPDATE attachments SET bytes=?1",
        [b"corrupt test fixture".as_slice()],
    )
    .unwrap();
    assert_eq!(p.run(&["list"])["investigations"][0]["id"], root);
    let read = json!({"op":"read","root":root,"id":root});
    assert!(
        !p.cli()
            .args(["request", &read.to_string()])
            .output()
            .unwrap()
            .status
            .success()
    );
    // A broken summary itself still makes the catalog unreadable.
    db.execute("UPDATE heads SET preview='{}' WHERE id=root", [])
        .unwrap();
    assert!(!p.cli().arg("list").output().unwrap().status.success());
    let health = p.run(&["doctor"]);
    assert_eq!(health["serviceRunning"], true);
    assert_eq!(health["catalogReadable"], false);
    assert!(
        health["findings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["code"] == "catalog")
    );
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

#[test]
fn stale_port_marker_does_not_block_a_new_generation() {
    let p = Project::new();
    let root = p.run(&["open", "Existing"])["root"].clone();
    let path = p.marker_path();
    let mut old: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(p.run(&["stop"])["status"], "stopped");
    old.as_object_mut().unwrap().remove("instance");
    old["api"] = json!(4);
    old["port"] = json!(1);
    fs::write(&path, old.to_string()).unwrap();
    assert_eq!(p.run(&["open", "Existing"])["root"], root);
    assert!(!p.instance().is_nil());
}

#[test]
fn idle_upgrade_preserves_the_project_and_waits_for_active_work() {
    let p = Project::new();
    let root = p.run(&["open", "Existing"])["root"].clone();
    let slow = p.waiting_run(&root);
    let path = p.marker_path();
    let before = p.instance();
    let mut marker: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    marker["api"] = json!(9);
    fs::write(&path, marker.to_string()).unwrap();
    let attempt = p.cli().arg("list").output().unwrap();
    fs::remove_file(p.project.join("ready")).unwrap();
    let completed = slow.wait_with_output().unwrap();
    assert!(!attempt.status.success());
    assert!(String::from_utf8_lossy(&attempt.stdout).contains("Work is active"));
    assert_eq!(p.instance(), before);
    assert_eq!(
        success_json(&completed)["result"]["output"]
            .as_str()
            .unwrap()
            .trim(),
        "done"
    );
    assert_eq!(p.run(&["open", "Existing"])["root"], root);
    assert_ne!(p.instance(), before);
}

#[test]
fn an_unknown_service_is_neither_replaced_nor_sent_an_edit() {
    let p = Project::new();
    let root = p.run(&["open", "Existing"])["root"].clone();
    let path = p.marker_path();
    let original = fs::read(&path).unwrap();
    let mut marker: Value = serde_json::from_slice(&original).unwrap();
    marker["api"] = json!(255);
    fs::write(&path, marker.to_string()).unwrap();
    let attempt = p
        .cli()
        .args(["request", r#"{"op":"write","content":"unintended"}"#])
        .output()
        .unwrap();
    assert!(!attempt.status.success());
    assert!(
        serde_json::from_slice::<Value>(&attempt.stdout).unwrap()["error"]
            .as_str()
            .unwrap()
            .contains("different workspace API"),
        "{attempt:?}"
    );
    assert_eq!(fs::read_to_string(&path).unwrap(), marker.to_string());
    fs::write(&path, original).unwrap();
    assert_eq!(p.run(&["open", "Existing"])["root"], root);
    assert_eq!(
        p.run(&["request", r#"{"op":"write","content":"first"}"#])["id"],
        "@1"
    );
}

#[test]
fn damaged_history_does_not_hide_live_owners_or_block_new_projects() {
    let p = Project::new();
    let root = p.run(&["open", "First"])["root"].clone();
    fs::write(p.history_path(), "not json").unwrap();
    assert_eq!(
        p.run(&["sessions"])["sessions"][0]["investigations"][0]["id"],
        root
    );
    let mut other = Project::new();
    other.sessions.clone_from(&p.sessions);
    other.run(&["open", "Independent"]);
    assert_eq!(
        p.run(&["sessions"])["sessions"].as_array().unwrap().len(),
        2
    );
    assert_eq!(p.run(&["open", "First"])["root"], root);
    other.run(&["stop"]);
    p.run(&["stop"]);
    assert_eq!(
        p.run(&["sessions", "--recent"])["sessions"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    p.assert_no_channels();
}

#[test]
fn an_attachment_is_discoverable_by_the_attaching_installation() {
    let mut p = Project::new();
    let root = p.run(&["open", "Shared"])["root"].clone();
    let owner = p.instance();
    p.exe = p
        ._temp
        .path()
        .join(format!("propolis{}", std::env::consts::EXE_SUFFIX));
    fs::copy(EXE, &p.exe).unwrap();
    assert_eq!(p.run(&["sessions"])["sessions"], json!([]));
    assert_eq!(p.run(&["open", "Shared"])["root"], root);
    assert_eq!(p.instance(), owner);
    assert_eq!(
        p.run(&["sessions"])["sessions"][0]["investigations"][0]["id"],
        root
    );
    p.run(&["stop"]);
    assert_eq!(
        p.run(&["sessions", "--recent"])["sessions"][0]["status"],
        "saved"
    );
}

#[test]
fn one_agent_retries_recent_history_after_lock_contention() {
    let p = Project::new();
    let root = p.run(&["open", "Retry"])["root"].clone();
    let index = p.history_path();
    let gate = fs::File::options()
        .read(true)
        .write(true)
        .open(index.with_extension("recent.lock"))
        .unwrap();
    fs2::FileExt::lock_exclusive(&gate).unwrap();
    fs::write(&index, "[]").unwrap();
    let agent = Dialogue::start(p.cli().args(["agent", "Retry"]));
    assert_eq!(agent.read()["root"], root);
    assert_eq!(fs::read(&index).unwrap(), b"[]");
    drop(gate);
    let responses = agent.finish(b"{}\n");
    assert_eq!(responses.len(), 1);
    assert_eq!(responses[0]["root"], root);
    assert_eq!(p.history_path(), index);
}

#[test]
fn automatic_starts_fail_during_activation_but_can_start_in_parallel() {
    let p = Project::new();
    p.run(&["open", "First"]);
    p.run(&["stop"]);
    let gate = fs::File::options()
        .read(true)
        .write(true)
        .open(p.history_path().with_extension("lock"))
        .unwrap();
    fs2::FileExt::try_lock_exclusive(&gate).unwrap();
    p.reject(&["open", "Interrupted"]);
    fs2::FileExt::unlock(&gate).unwrap();
    fs2::FileExt::try_lock_shared(&gate).unwrap();
    assert_eq!(
        p.run(&["list"])["investigations"].as_array().unwrap().len(),
        1
    );
}

#[test]
fn killed_event_subscriber_leaves_no_request_files() {
    let p = Project::new();
    let root = p.run(&["open", "Abandoned wait"])["root"].clone();
    let inbox = p.sessions.join(p.instance().to_string());
    let mut client = p.spawn_agent(
        "poller",
        json!({
            "op":"events", "root": root, "since":9999, "waitMs":60000
        }),
    );
    thread::sleep(Duration::from_millis(250));
    assert!(client.try_wait().unwrap().is_none());
    client.kill().unwrap();
    client.wait().unwrap();
    for entry in fs::read_dir(inbox).unwrap() {
        let name = entry.unwrap().file_name();
        assert!(name == "owner" || name == "clients");
    }
    assert_eq!(p.run(&["list"])["investigations"][0]["id"], root);
}

#[test]
fn agent_stream_preserves_frames_larger_than_the_pipe_buffer() {
    let p = Project::new();
    let content = "\u{e9}".repeat(100_000);
    let write = json!({"op":"write","content":content});
    let read = json!({"op":"read","id":"@1","budget":131072});
    // Keep a large input queued while the client sends the full read reply.
    let next = json!({"op":"write","content":"x".repeat(200_000)});
    let replies = lines(
        p.cli().args(["agent", "Large text"]),
        format!("{write}\n{read}\n{next}\n"),
    );
    assert_eq!(replies.len(), 4);
    assert_eq!(replies[1]["id"], "@1", "{}", replies[1]["error"]);
    assert!(replies[2]["content"] == content, "{}", replies[2]["error"]);
    assert_eq!(replies[3]["id"], "@2", "{}", replies[3]["error"]);
}
