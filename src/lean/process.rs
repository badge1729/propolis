//! Bounded I/O and cancellation for Lean and Lake. A cancelled session
//! cannot share a protocol stream or a cached import with a later job.
use std::{
    fs,
    io::{self, BufRead, BufReader, Read, Write},
    path::Path,
    process::{ChildStdin, Stdio},
    sync::mpsc::{self, Receiver},
    thread,
    time::Duration,
};

use anyhow::{Context, Result, bail, ensure};
use serde_json::Value;
use tempfile::TempDir;
use uuid::Uuid;

use super::{WORKER, project::Compiler};
use crate::process::Group;

pub(crate) const MAX_RESPONSE: u64 = 32 << 20;

pub(super) use crate::process::{Deadline, capture};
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

fn read_frame(reader: &mut impl BufRead, limit: u64) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    reader.take(limit + 1).read_until(b'\n', &mut bytes)?;
    ensure!(
        bytes.len() as u64 <= limit,
        "Lean response exceeds {limit} bytes"
    );
    Ok(bytes)
}

pub(super) struct Worker {
    child: Group,
    stdin: Option<ChildStdin>,
    lines: Receiver<Result<Vec<u8>>>,
    diagnostics: Output,
    key: String,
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
        let (mut child, stdout, stderr) = Group::piped(
            compiler
                .invoke()
                .arg("--run")
                .arg(script)
                .stdin(Stdio::piped()),
        )
        .context("Launching Lean verifier")?;
        let diagnostics = drain(stderr)?;
        let mut input = BufReader::new(stdout);
        let (tx, lines) = mpsc::sync_channel(1);
        thread::Builder::new()
            .spawn(move || {
                loop {
                    let line = read_frame(&mut input, MAX_RESPONSE);
                    if matches!(&line, Ok(bytes) if bytes.is_empty()) {
                        break;
                    }
                    let failed = line.is_err();
                    if tx.send(line).is_err() || failed {
                        break;
                    }
                }
            })
            .context("Starting Lean protocol reader")?;
        let mut worker = Self {
            stdin: child.take_stdin(),
            child,
            lines,
            diagnostics,
            key,
            compiler,
            temp,
        };
        // Do not report a running job before Lean has compiled the verifier.
        worker
            .receive(deadline, "Waiting for Lean verifier readiness", |line| {
                (line.trim_ascii() == b"propolis-ready").then_some(())
            })
            .with_context(|| format!("Starting Lean verifier for {}", worker.compiler.toolchain))?;
        Ok(worker)
    }

    pub fn reuse(mut self, project: &Path, key: &str) -> Option<Self> {
        (self.compiler.cwd == project
            && self.key == key
            && self.compiler.unchanged()
            && matches!(self.child.try_wait(), Ok(None)))
        .then_some(self)
    }

    // Only the exact startup marker or a response carrying this request's
    // token is protocol data. Retain a bounded prefix of other output on error.
    fn receive<T>(
        &mut self,
        deadline: &Deadline,
        phase: &str,
        accept: impl Fn(&[u8]) -> Option<T>,
    ) -> Result<T> {
        let mut diagnostics = Vec::new();
        loop {
            let line = match deadline.recv(&self.lines) {
                Ok(line) => line?,
                Err(error) => {
                    // Close the process tree before waiting for its diagnostic pipe.
                    self.child.stop_tree();
                    let out = String::from_utf8_lossy(&diagnostics);
                    let err = last_diagnostics(&self.diagnostics);
                    let details = format!("{out}{err}");
                    return Err(error.context(if details.trim().is_empty() {
                        phase.to_owned()
                    } else {
                        format!("{phase}: {details:.1024}")
                    }));
                }
            };
            if let Some(reply) = accept(&line) {
                return Ok(reply);
            }
            diagnostics.extend_from_slice(&line[..line.len().min(4096 - diagnostics.len())]);
        }
    }

    pub fn submit(&mut self, mut value: Value, deadline: &Deadline) -> Result<Value> {
        deadline.check()?;
        let token = Uuid::new_v4().simple().to_string();
        value["token"] = Value::String(token.clone());
        let mut request = serde_json::to_vec(&value)?;
        drop(value);
        request.push(b'\n');
        // Writing can block on an unresponsive compiler or a cold start.
        let mut stdin = self.stdin.take().context("Lean input closed")?;
        let (tx, rx) = mpsc::channel();
        thread::Builder::new()
            .spawn(move || {
                let result = stdin.write_all(&request).and_then(|_| stdin.flush());
                let _ = tx.send((stdin, result));
            })
            .context("Starting Lean protocol writer")?;
        let (stdin, written) = deadline.recv(&rx)?;
        self.stdin = Some(stdin);
        written.context("Sending request to Lean")?;
        let result: Value = self
            .receive(deadline, "Lean stopped", |line| {
                line.strip_prefix(token.as_bytes())
                    .map(serde_json::from_slice)
            })?
            .context("Parsing Lean response")?;
        if let Some(failure) = result["failure"].as_str() {
            bail!("Lean: {failure}")
        }
        Ok(result)
    }

    // Run the complete exported module through the stock compiler as a file.
    // This also catches differences between the interactive and batch modes.
    pub fn replay(&mut self, source: &str, deadline: &Deadline) -> Result<()> {
        let path = self.temp.path().join("Workspace.lean");
        fs::write(&path, source)?;
        // Release the in-process import cache before starting another compiler.
        drop(self.stdin.take());
        let status = deadline.wait(&mut self.child)?;
        ensure!(
            status.success(),
            "Lean verifier stopped before replay ({status}): {}",
            last_diagnostics(&self.diagnostics)
        );
        let mut cmd = self.compiler.invoke();
        cmd.arg(path);
        capture(cmd, deadline).context("Fresh Lean replay")?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use std::{sync::atomic::AtomicBool, time::Instant};

    #[test]
    fn protocol_frames_stop_at_the_newline_or_first_excess_byte() -> Result<()> {
        let mut stream = b"abc\ndefghij\n".as_slice();
        assert_eq!(read_frame(&mut stream, 4)?, b"abc\n");
        assert!(read_frame(&mut stream, 4).is_err());
        assert_eq!(stream, b"ij\n");
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn finished_commands_do_not_wait_for_descendants_to_close_the_pipes() -> Result<()> {
        let mut command = std::process::Command::new("/bin/sh");
        command.args(["-c", "sleep 30 & printf done"]);
        let deadline = Deadline {
            phase: crate::process::Phase::Lean("test"),
            cancel: &AtomicBool::new(false),
            end: Instant::now() + Duration::from_secs(5),
        };
        assert_eq!(capture(command, &deadline)?, "done");
        Ok(())
    }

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
