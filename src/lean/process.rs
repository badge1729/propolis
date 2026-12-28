//! Bounded I/O and cancellation for Lean and Lake. A cancelled session
//! cannot share a protocol stream or a cached import with a later job.
use std::{
    ffi::OsStr,
    fs,
    io::{self, BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    process::{ChildStdout, Command, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver},
    },
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail, ensure};
use serde_json::Value;
use tempfile::TempDir;
use uuid::Uuid;

use super::{WORKER, project::Compiler};
use crate::experiment::Group;

const POLL: Duration = Duration::from_millis(25);
const MAX_RESPONSE: u64 = 32 << 20;

pub(super) struct Deadline<'a> {
    pub cancel: &'a AtomicBool,
    pub end: Instant,
}

impl Deadline<'_> {
    pub fn check(&self) -> Result<()> {
        ensure!(!self.cancel.load(Ordering::Acquire), "Lean check cancelled");
        ensure!(Instant::now() < self.end, "Lean check timed out");
        Ok(())
    }

    fn recv<T>(&self, rx: &Receiver<T>) -> Result<T> {
        loop {
            self.check()?;
            let remaining = self.end.saturating_duration_since(Instant::now());
            match rx.recv_timeout(POLL.min(remaining)) {
                Ok(v) => {
                    self.check()?;
                    return Ok(v);
                }
                Err(mpsc::RecvTimeoutError::Timeout) => (),
                Err(mpsc::RecvTimeoutError::Disconnected) => bail!("Lean worker disconnected"),
            }
        }
    }
}

pub(super) fn command(bin: impl AsRef<OsStr>) -> Command {
    let mut cmd = Command::new(bin);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    cmd
}

type Output = Receiver<io::Result<String>>;

fn read_output(mut reader: impl Read) -> io::Result<String> {
    const LIMIT: u64 = 1024 * 1024;
    let mut output = Vec::new();
    reader.by_ref().take(LIMIT).read_to_end(&mut output)?;
    // Always keep draining the pipe, even when the diagnostic budget is full.
    // Repeatedly shifting retained bytes can otherwise starve a noisy process.
    if io::copy(&mut reader, &mut io::sink())? > 0 {
        output.extend_from_slice(b"\n[output truncated]");
    }
    Ok(String::from_utf8_lossy(&output).into_owned())
}

fn drain(reader: impl Read + Send + 'static) -> Result<Output> {
    let (tx, rx) = mpsc::channel();
    thread::Builder::new()
        .spawn(move || {
            let _ = tx.send(read_output(reader));
        })
        .context("Starting Lean output reader")?;
    Ok(rx)
}

fn last_diagnostics(output: &Output) -> String {
    match output.recv_timeout(Duration::from_millis(200)) {
        Ok(Ok(text)) => text,
        Ok(Err(error)) => error.to_string(),
        Err(_) => String::new(),
    }
}

fn launch(cmd: &mut Command) -> Result<(Group, ChildStdout, Output)> {
    let mut group = Group::spawn(cmd)
        .with_context(|| format!("Launching {}", cmd.get_program().to_string_lossy()))?;
    let child = &mut group.child;
    let stdout = child.stdout.take().context("Missing Lean command stdout")?;
    let stderr = child.stderr.take().context("Missing Lean command stderr")?;
    Ok((group, stdout, drain(stderr)?))
}

pub(super) fn capture(mut cmd: Command, deadline: &Deadline) -> Result<String> {
    deadline.check()?;
    let (mut child, stdout, err) = launch(&mut cmd)?;
    let out = drain(stdout)?;
    loop {
        deadline.check()?;
        if let Some(status) = child.child.try_wait()? {
            let stdout = deadline.recv(&out)??;
            let stderr = deadline.recv(&err)??;
            ensure!(
                status.success(),
                "Lean command failed ({status}): {}{}",
                stderr.trim(),
                stdout.trim()
            );
            return Ok(stdout);
        }
        thread::sleep(POLL);
    }
}

pub(super) struct Worker {
    child: Group,
    lines: Receiver<Result<Vec<u8>>>,
    diagnostics: Output,
    pub project: PathBuf,
    pub key: String,
    pub compiler: Compiler,
    temp: TempDir,
}

impl Worker {
    pub fn start(project: &Path, key: String, deadline: &Deadline) -> Result<Self> {
        let compiler = Compiler::resolve(project, deadline)?;
        let temp = tempfile::Builder::new()
            .prefix("propolis-lean-")
            .tempdir()?;
        let script = temp.path().join("Verify.lean");
        fs::write(&script, WORKER)?;
        deadline.check()?;
        let (child, stdout, diagnostics) = launch(
            compiler
                .invoke()
                .arg("--run")
                .arg(script)
                .stdin(Stdio::piped()),
        )
        .context("Launching Lean verifier")?;
        let mut input = BufReader::new(stdout);
        let (tx, rx) = mpsc::sync_channel(8);
        thread::Builder::new()
            .spawn(move || {
                loop {
                    let mut line = Vec::new();
                    let read = input
                        .by_ref()
                        .take(MAX_RESPONSE + 1)
                        .read_until(b'\n', &mut line);
                    match read {
                        Ok(0) => break,
                        Ok(n) if n as u64 > MAX_RESPONSE => {
                            let _ = tx.send(Err(anyhow::anyhow!("Lean response exceeds 32 MiB")));
                            break;
                        }
                        Err(err) => {
                            let _ = tx.send(Err(err.into()));
                            break;
                        }
                        Ok(_) => {
                            if tx.send(Ok(line)).is_err() {
                                break;
                            }
                        }
                    }
                }
            })
            .context("Starting Lean protocol reader")?;
        // Wait for actual Lean initialization, including compilation of the
        // verifier, before reporting the job as running to watching clients.
        let mut startup = String::new();
        loop {
            match deadline.recv(&rx) {
                Ok(line) => {
                    let line = line?;
                    let text = String::from_utf8_lossy(&line);
                    if text.trim() == "propolis-ready" {
                        break;
                    }
                    if startup.len() < 4096 {
                        startup.extend(text.chars().take(4096));
                    }
                }
                Err(e) => {
                    deadline.check()?;
                    let stderr = last_diagnostics(&diagnostics);
                    return Err(e.context(format!("Starting Lean verifier: {startup}{stderr}")));
                }
            }
        }
        Ok(Self {
            child,
            lines: rx,
            diagnostics,
            project: project.to_owned(),
            key,
            compiler,
            temp,
        })
    }

    pub fn alive(&mut self) -> bool {
        matches!(self.child.child.try_wait(), Ok(None))
    }

    pub fn submit(&mut self, mut value: Value, deadline: &Deadline) -> Result<Value> {
        deadline.check()?;
        let statement_only = value["statement"].is_string();
        let token = Uuid::new_v4().simple().to_string();
        value["token"] = Value::String(token.clone());
        let mut request = serde_json::to_vec(&value)?;
        request.push(b'\n');
        // Writing can block on an unresponsive compiler or a cold start.
        let mut stdin = self.child.child.stdin.take().context("Lean input closed")?;
        let (tx, rx) = mpsc::channel();
        thread::Builder::new()
            .spawn(move || {
                let result = stdin.write_all(&request).and_then(|_| stdin.flush());
                let _ = tx.send((stdin, result));
            })
            .context("Starting Lean protocol writer")?;
        let (stdin, written) = deadline.recv(&rx)?;
        self.child.child.stdin = Some(stdin);
        written.context("Sending request to Lean")?;
        let mut diagnostics = String::new();
        loop {
            let line = match deadline.recv(&self.lines) {
                Ok(line) => line?,
                Err(error) => {
                    deadline.check()?;
                    let err = last_diagnostics(&self.diagnostics);
                    return Err(error.context(format!("Lean stopped: {diagnostics}{err}")));
                }
            };
            let Some(payload) = line.strip_prefix(token.as_bytes()) else {
                if diagnostics.len() < 4096 {
                    diagnostics.push_str(&String::from_utf8_lossy(&line[..line.len().min(4096)]));
                }
                continue;
            };
            let result: Value = serde_json::from_slice(payload).context("Parsing Lean response")?;
            if let Some(failure) = result["failure"].as_str() {
                bail!("Lean: {failure}")
            }
            ensure!(
                matches!(
                    (statement_only, result["status"].as_str()),
                    (true, Some("valid" | "repair")) | (false, Some("checked" | "repair" | "open"))
                ),
                "Invalid Lean status"
            );
            return Ok(result);
        }
    }

    // Run the complete exported module through the stock compiler as a file.
    // This also catches differences between the interactive and batch modes.
    pub fn replay(&mut self, source: &str, deadline: &Deadline) -> Result<()> {
        let path = self.temp.path().join("Workspace.lean");
        fs::write(&path, source)?;
        // Release the in-process import cache before starting another compiler.
        drop(self.child.child.stdin.take());
        loop {
            deadline.check()?;
            if let Some(status) = self.child.child.try_wait()? {
                ensure!(
                    status.success(),
                    "Lean verifier stopped before replay ({status}): {}",
                    last_diagnostics(&self.diagnostics)
                );
                break;
            }
            thread::sleep(POLL);
        }
        let mut cmd = self.compiler.invoke();
        cmd.arg(path);
        capture(cmd, deadline).context("Fresh Lean replay")?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounded_diagnostics_drain_the_entire_stream() -> Result<()> {
        let mut reader = io::repeat(b'x').take(2 * 1024 * 1024);
        let text = read_output(&mut reader)?;
        assert_eq!(reader.limit(), 0);
        assert!(text.ends_with("[output truncated]"));
        assert!(text.len() < 1024 * 1024 + 32);
        assert_eq!(read_output(io::empty())?, "");
        Ok(())
    }
}
