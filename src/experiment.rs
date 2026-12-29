//! Explicit, trusted local experiments. Time, output and process lifetime are
//! bounded here. A process group is not an isolation boundary for untrusted code.
use crate::{digest, process::Group};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    env,
    io::{self, Read, Seek, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, RecvTimeoutError, SyncSender},
    },
    thread,
    time::{Duration, Instant},
};

pub(crate) const DEFAULT_OUTPUT: u64 = 256 * 1024;
pub(crate) const DEFAULT_TIME: u64 = 30_000;
pub(crate) const MAX_OUTPUT: u64 = 16 * 1024 * 1024;
pub(crate) const MAX_TIME: u64 = 7 * 24 * 60 * 60 * 1000;

fn limit(request: &Value, key: &str, default: u64, max: u64) -> Result<u64> {
    let Some(value) = request.get(key) else {
        return Ok(default);
    };
    value
        .as_u64()
        .filter(|v| (1..=max).contains(v))
        .with_context(|| format!("{key} must be an integer between 1 and {max}"))
}

/// Available program formats. Runtime tools are optional and discovered locally.
pub const LANGUAGES: &[&str] = &[
    "python",
    "javascript",
    "shell",
    "rust",
    "sympy",
    "sage",
    "gp",
    "z3",
];

fn executable(language: &str) -> Result<(PathBuf, &'static str)> {
    let (name, suffix) = match language {
        "python" | "sympy" => {
            if let Some(path) = env::var_os("PROPOLIS_PYTHON") {
                return Ok((path.into(), ".py"));
            }
            (if cfg!(windows) { "python" } else { "python3" }, ".py")
        }
        "javascript" => ("node", ".mjs"),
        "shell" if cfg!(windows) => ("powershell", ".ps1"),
        "shell" => return Ok(("/bin/sh".into(), ".sh")),
        "rust" => ("rustc", ".rs"),
        "sage" => ("sage", ".py"),
        "gp" => ("gp", ".gp"),
        "z3" => ("z3", ".smt2"),
        _ => bail!("Unsupported language {language}"),
    };
    let file = format!("{name}{}", env::consts::EXE_SUFFIX);
    for dir in env::split_paths(&env::var_os("PATH").unwrap_or_default()) {
        // The Microsoft Store stub may precede a working Python interpreter.
        if cfg!(windows)
            && name == "python"
            && dir
                .file_name()
                .is_some_and(|x| x.eq_ignore_ascii_case("WindowsApps"))
        {
            continue;
        }
        let path = dir.join(&file);
        if path.is_absolute() && path.is_file() {
            return Ok((path, suffix));
        }
    }
    bail!("Cannot find {file} on PATH")
}

/// The deadline covers tool startup, compilation and execution together.
struct Budget<'a> {
    cancel: &'a AtomicBool,
    deadline: Instant,
    timeout_ms: u64,
}

impl Budget<'_> {
    fn check(&self) -> Result<()> {
        ensure!(!self.cancel.load(Ordering::Acquire), "Cancelled");
        ensure!(
            Instant::now() < self.deadline,
            "Time limit exceeded ({} ms)",
            self.timeout_ms
        );
        Ok(())
    }
}

fn executable_hash(mut file: impl Read, budget: &Budget) -> Result<String> {
    let mut hash = Sha256::new();
    let mut buffer = [0; 8192];
    loop {
        budget.check()?;
        match file.read(&mut buffer) {
            Ok(0) => return Ok(hex::encode(hash.finalize())),
            Ok(n) => hash.update(&buffer[..n]),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e.into()),
        }
    }
}

// Bound producer memory as well as the bytes retained by the consumer.
type Chunk = (bool, io::Result<Vec<u8>>);

fn collect(
    mut stream: impl Read + Send + 'static,
    err: bool,
    tx: SyncSender<Chunk>,
) -> io::Result<()> {
    thread::Builder::new()
        .name("experiment-output".into())
        .spawn(move || {
            let mut buf = [0; 8192];
            loop {
                match stream.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        if tx.send((err, Ok(buf[..n].to_vec()))).is_err() {
                            break;
                        }
                    }
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(e) => {
                        let _ = tx.send((err, Err(e)));
                        break;
                    }
                }
            }
        })?;
    Ok(())
}

#[derive(Default)]
struct Output {
    stdout: Vec<u8>,
    stderr: Vec<u8>,
    exit_code: Option<i32>,
}

impl Output {
    fn execute(&mut self, command: &mut Command, budget: &Budget, limit: usize) -> Result<()> {
        budget.check()?;
        let (mut process, stdout, stderr) =
            Group::piped(command).context("Starting experiment process")?;
        let (tx, rx) = mpsc::sync_channel(8);
        collect(stdout, false, tx.clone())?;
        collect(stderr, true, tx)?;
        let tick = Duration::from_millis(10);
        let mut closed = false;
        // Pipes may reach EOF before the parent exits, or still contain
        // buffered diagnostics after it exits. Wait for both independently.
        loop {
            budget.check()?;
            if let Some(exit) = process.try_wait()? {
                self.exit_code = exit.code();
                if closed {
                    ensure!(exit.success(), "Process failed ({exit})");
                    return Ok(());
                }
            }
            let delay = tick.min(budget.deadline.saturating_duration_since(Instant::now()));
            if closed {
                thread::sleep(delay);
                continue;
            }
            match rx.recv_timeout(delay) {
                Ok((err, bytes)) => {
                    let bytes = bytes?;
                    let remaining = limit - self.stdout.len() - self.stderr.len();
                    let dest = if err {
                        &mut self.stderr
                    } else {
                        &mut self.stdout
                    };
                    dest.extend_from_slice(&bytes[..bytes.len().min(remaining)]);
                    ensure!(bytes.len() <= remaining, "Output exceeded {limit} bytes");
                }
                Err(RecvTimeoutError::Disconnected) => closed = true,
                Err(RecvTimeoutError::Timeout) => {}
            }
        }
    }
}

/// Keep invalid UTF-8 in a program's output from expanding the stored reply
/// beyond the caller's budget. Truncation never splits a valid code point.
fn text(bytes: &[u8]) -> String {
    let s = String::from_utf8_lossy(bytes);
    s[..s.floor_char_boundary(bytes.len().min(s.len()))].to_owned()
}

// Keep discovery and execution on exactly the same interpreter and flags.
// SymPy is a package, so probe its version in the selected Python environment.
fn version_args(language: &str) -> &'static [&'static str] {
    match language {
        "sympy" => &[
            "-c",
            "import sys, sympy; print('Python', sys.version.split()[0], 'SymPy', sympy.__version__)",
        ],
        "rust" => &["-Vv"],
        "z3" => &["-version"],
        "gp" => &["--version-short"],
        _ => &["--version"],
    }
}

fn version(
    language: &str,
    tool: &Path,
    project: Option<&Path>,
    out: &mut Output,
    budget: &Budget,
) -> Result<String> {
    let mut probe = Command::new(tool);
    probe.stdin(Stdio::null()).args(version_args(language));
    // Do not import a project's local sympy.py during runtime discovery.
    let isolated;
    if language == "sympy" {
        isolated = tempfile::tempdir()?;
        probe.current_dir(isolated.path());
    } else if let Some(dir) = project {
        probe.current_dir(dir);
    }
    out.execute(&mut probe, budget, 4096)
        .with_context(|| format!("Cannot probe {language}"))?;
    let banner = if out.stdout.is_empty() {
        &out.stderr
    } else {
        &out.stdout
    };
    Ok(text(banner).trim().to_owned())
}

/// Report locally available experiment tools without installing or running a project.
pub fn runtimes() -> Value {
    let mut report = json!({});
    for &language in LANGUAGES {
        let mut info = json!({});
        let result = executable(language).and_then(|(tool, _)| {
            info["executable"] = json!(tool.to_string_lossy());
            if language != "shell" {
                let budget = Budget {
                    cancel: &AtomicBool::new(false),
                    deadline: Instant::now() + Duration::from_secs(5),
                    timeout_ms: 5_000,
                };
                let banner = version(language, &tool, None, &mut Output::default(), &budget)?;
                info["version"] = json!(banner);
            } else {
                ensure!(tool.is_file(), "Cannot find system shell");
            }
            Ok(())
        });
        info["available"] = json!(result.is_ok());
        if let Err(error) = result {
            info["error"] = json!(format!("{error:#}"));
        }
        report[language] = info;
    }
    report
}

/// Run trusted source with pinned JSON inputs and bounded output.
///
/// # Errors
///
/// Invalid requests and host I/O failures return errors. Program failures
/// and incomplete runs are reported in the returned result.
pub fn run(project: &Path, request: &Value, cancel: &AtomicBool) -> Result<Value> {
    let language = request["language"]
        .as_str()
        .context("Expected a language")?;
    let source = request["source"].as_str().context("Expected source text")?;
    let timeout_ms = limit(request, "timeoutMs", DEFAULT_TIME, MAX_TIME)?;
    let output_limit = limit(request, "outputLimit", DEFAULT_OUTPUT, MAX_OUTPUT)? as usize;
    let budget = Budget {
        cancel,
        deadline: Instant::now() + Duration::from_millis(timeout_ms),
        timeout_ms,
    };
    let no_inputs = json!([]);
    let inputs = request.get("inputs").unwrap_or(&no_inputs);
    ensure!(inputs.is_array(), "Expected pinned inputs as an array");
    let batch = matches!(language, "gp" | "z3");
    ensure!(
        !batch || inputs.as_array().is_some_and(Vec::is_empty),
        "{language} accepts self-contained source only. Use Python for JSON inputs."
    );
    let bytes = serde_json::to_vec(inputs)?;
    let mut meta = json!({
        "language":language, "timeoutMs":timeout_ms, "outputLimit":output_limit,
        "os":env::consts::OS, "arch":env::consts::ARCH, "project":project.to_string_lossy(),
        "sourceHash":digest(source), "inputsHash":digest(&bytes)
    });
    let mut out = Output::default();
    let mut phase = "prepare";
    let attempt = (|| -> Result<()> {
        budget.check()?;
        let (tool, suffix) = executable(language)?;
        meta["executable"] = json!(tool.to_string_lossy());
        let project = std::path::absolute(project)?;
        // Record a version without exposing the ambient environment, which
        // may contain credentials. This probe shares the overall deadline.
        if language != "shell" {
            let mut probe = Output::default();
            match version(language, &tool, Some(&project), &mut probe, &budget) {
                Ok(banner) => meta["version"] = json!(banner),
                Err(error) => {
                    probe.stdout.truncate(output_limit);
                    probe.stderr.truncate(output_limit - probe.stdout.len());
                    out = probe;
                    return Err(error);
                }
            }
        } else if let Ok(file) = std::fs::File::open(&tool) {
            meta["binaryHash"] = json!(executable_hash(file, &budget)?);
        }
        // A seekable stdin avoids blocked writer threads when a program
        // ignores a large pinned input. No input or code in the command line.
        budget.check()?;
        let stdin = if batch {
            // GP continues reading commands after a script. Never parse pins as GP source.
            Stdio::null()
        } else {
            let mut data = tempfile::tempfile()?;
            data.write_all(&bytes)?;
            data.rewind()?;
            Stdio::from(data)
        };
        // Putting scripts in the project supports relative Python/ES imports.
        let mut script = tempfile::Builder::new()
            .prefix(".propolis-")
            .suffix(suffix)
            .tempfile_in(&project)?;
        script.write_all(source.as_bytes())?;
        let script = script.into_temp_path();

        let mut command = Command::new(&tool);
        let scratch;
        match language {
            "rust" => {
                phase = "compile";
                scratch = tempfile::tempdir()?;
                let binary = scratch
                    .path()
                    .join(format!("experiment{}", env::consts::EXE_SUFFIX));
                command
                    .current_dir(&project)
                    .stdin(Stdio::null())
                    .args(["--edition=2024", "--crate-name", "experiment"])
                    .arg(&script)
                    .arg("-o")
                    .arg(&binary);
                out.execute(&mut command, &budget, output_limit)?;
                out.exit_code = None;
                command = Command::new(binary);
            }
            "javascript" => {
                // Keep both module syntax (including top-level await) and the
                // project-local require calls used in earlier experiments.
                const PRELOAD: &str = concat!(
                    "data:text/javascript,import{createRequire}from'node:module';",
                    "globalThis.require=createRequire(process.argv[1])"
                );
                // Canonical Windows paths start with \\?\, which Node can
                // misinterpret as a device name when resolving the entry.
                command.args(["--import", PRELOAD]).arg(
                    script
                        .file_name()
                        .context("Missing experiment script name")?,
                );
            }
            "sage" | "sympy" | "python" => {
                if language == "sage" {
                    command.arg("-python");
                }
                command.args(["-X", "utf8", "-u"]).arg(&script);
            }
            "gp" => {
                command.args(["-f", "-q", "-D", "recover=0"]).arg(&script);
            }
            "z3" => {
                command.arg("-smt2").arg(&script);
            }
            "shell" if cfg!(windows) => {
                // Parse separately so using/param can appear first and
                // PowerShell 5 does not down-convert mathematical symbols.
                command.env("PROPOLIS_SCRIPT", &script).args([
                    "-NoProfile",
                    "-NonInteractive",
                    "-Command",
                    r"$ProgressPreference='SilentlyContinue'
$ErrorActionPreference='Stop'
[Console]::InputEncoding=[Console]::OutputEncoding=[Text.UTF8Encoding]::new($false)
& ([scriptblock]::Create([IO.File]::ReadAllText($env:PROPOLIS_SCRIPT)))
if (-not $?) { exit 1 }",
                ]);
            }
            "shell" => {
                command.arg(&script);
            }
            _ => bail!("Unsupported experiment language {language}"),
        }
        phase = "execute";
        command.current_dir(&project).stdin(stdin);
        out.execute(&mut command, &budget, output_limit)
    })();
    let mut result = json!({
        "status":if attempt.is_ok() {"finished"} else {"failed"},
        "evidence":"experimental", "environment":meta, "phase":phase, "exitCode":out.exit_code,
        "output":text(&out.stdout), "stderr":text(&out.stderr),
    });
    if let Err(error) = attempt {
        result["error"] = json!(format!("{error:#}"));
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn execute(request: Value) -> Value {
        let project = tempfile::tempdir().unwrap();
        let path = project.path().canonicalize().unwrap();
        let result = run(&path, &request, &AtomicBool::new(false)).unwrap();
        assert_eq!(project.path().read_dir().unwrap().count(), 0);
        result
    }

    #[test]
    fn executable_hash_checks_the_budget_on_interrupted_reads() {
        struct Interrupt<'a>(&'a AtomicBool);
        impl Read for Interrupt<'_> {
            fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
                self.0.store(true, Ordering::Release);
                Err(io::ErrorKind::Interrupted.into())
            }
        }

        let cancel = AtomicBool::new(false);
        let budget = Budget {
            cancel: &cancel,
            deadline: Instant::now() + Duration::from_secs(1),
            timeout_ms: 1000,
        };
        let bytes = vec![42; 16_385];
        assert_eq!(executable_hash(&bytes[..], &budget).unwrap(), digest(bytes));
        let error = executable_hash(Interrupt(&cancel), &budget).unwrap_err();
        assert_eq!(error.to_string(), "Cancelled");
    }

    #[test]
    fn shell_preserves_utf8_and_stdin() {
        let script = if cfg!(windows) {
            "using namespace System.Text\necho '∀ x, α ≤ β'\n[Console]::In.ReadToEnd()"
        } else {
            "echo '∀ x, α ≤ β'\ncat"
        };
        let result = execute(json!({
            "language":"shell","source":script,"inputs":[{"content":"∃ y"}],
        }));
        assert_eq!(result["status"], "finished", "{result}");
        assert_eq!(
            result["output"]
                .as_str()
                .unwrap()
                .lines()
                .collect::<Vec<_>>(),
            ["∀ x, α ≤ β", r#"[{"content":"∃ y"}]"#]
        );
        assert_eq!(result["stderr"], "");
    }

    #[test]
    fn nonzero_exit_retains_diagnostics_without_claiming_success() {
        let cmd = if cfg!(windows) {
            "[Console]::Error.WriteLine('bounded failure'); exit 7"
        } else {
            "echo 'bounded failure' >&2; exit 7"
        };
        let result = execute(json!({"language":"shell","source":cmd}));
        assert_eq!(result["status"], "failed", "{result}");
        assert_eq!(result["exitCode"], 7);
        assert!(
            result["stderr"]
                .as_str()
                .unwrap()
                .contains("bounded failure")
        );
    }

    #[test]
    fn python_and_javascript_can_read_exact_pins() {
        for (language, source) in [
            (
                "python",
                "import sys,json\nprint(json.load(sys.stdin)[0]['revision'])",
            ),
            (
                "javascript",
                "await Promise.resolve(); console.log(JSON.parse(require('node:fs').readFileSync(0,'utf8'))[0].revision)",
            ),
        ] {
            if executable(language).is_err() {
                continue;
            }
            let inputs = json!([{"id":"p1","revision":12,"content":"α".repeat(100_000)}]);
            let result = execute(json!({"language":language,"source":source,"inputs":inputs}));
            assert_eq!(result["status"], "finished", "{result}");
            assert_eq!(result["evidence"], "experimental");
            assert_eq!(result["output"].as_str().unwrap().trim(), "12");
            assert_eq!(
                result["environment"]["inputsHash"],
                digest(serde_json::to_vec(&inputs).unwrap())
            );
            assert_eq!(result["environment"]["sourceHash"], digest(source));
        }
    }

    #[test]
    fn output_is_bounded_across_streams() {
        if executable("javascript").is_err() {
            return;
        }
        let result = execute(json!({
            "language":"javascript","outputLimit":8192,
            "source":"process.stdout.write('x'.repeat(5000)); process.stderr.write('y'.repeat(5000))"
        }));
        assert_eq!(result["status"], "failed", "{result}");
        assert_eq!(result["error"], "Output exceeded 8192 bytes");
        assert_eq!(
            result["output"].as_str().unwrap().len() + result["stderr"].as_str().unwrap().len(),
            8192
        );
    }

    #[test]
    fn rust_compiles_source_and_reports_compiler_errors() {
        let result = execute(
            json!({"language":"rust","source":r#"fn main(){println!("verified by experiment");}"#}),
        );
        assert_eq!(result["status"], "finished", "{result}");
        assert!(
            result["output"]
                .as_str()
                .unwrap()
                .contains("verified by experiment")
        );
        let bad = execute(json!({"language":"rust","source":"fn main() { does_not_exist(); }"}));
        assert_eq!(bad["phase"], "compile", "{bad}");
        assert_eq!(bad["status"], "failed");
        assert!(bad["stderr"].as_str().unwrap().contains("does_not_exist"));
    }

    #[test]
    fn limits_and_precancellation_prevent_launch() {
        let project = tempfile::tempdir().unwrap();
        let request = json!({"language":"shell","source":"echo wrong > launched"});
        let result = run(project.path(), &request, &AtomicBool::new(true)).unwrap();
        assert_eq!(result["error"], "Cancelled");
        let bad = json!({"language":"shell","source":"echo wrong > launched","timeoutMs":0});
        assert!(run(project.path(), &bad, &AtomicBool::new(false)).is_err());
        assert!(!project.path().join("launched").exists());
    }

    #[test]
    fn timeout_and_live_cancel_stop_descendants() {
        if executable("python").is_err() {
            return;
        }
        let project = tempfile::tempdir().unwrap();
        let timed = execute(
            json!({"language":"python","source":"import time;time.sleep(90)","timeoutMs":100}),
        );
        assert!(
            timed["error"]
                .as_str()
                .unwrap()
                .contains("Time limit exceeded"),
            "{timed}"
        );
        let script = r#"import subprocess,sys,time
subprocess.Popen([sys.executable,'-c','import time; open("ready","w").close(); time.sleep(0.75); open("leaked","w").close()'])
time.sleep(90)"#;
        let cancel = AtomicBool::new(false);
        thread::scope(|scope| {
            let job = scope.spawn(|| {
                run(
                    project.path(),
                    &json!({
                        "language":"python","source":script,"timeoutMs":10_000
                    }),
                    &cancel,
                )
                .unwrap()
            });
            let start = Instant::now();
            while !project.path().join("ready").exists()
                && start.elapsed().as_secs() < 8
                && !job.is_finished()
            {
                thread::sleep(Duration::from_millis(10));
            }
            cancel.store(true, Ordering::Release);
            let result = job.join().unwrap();
            assert_eq!(result["error"], "Cancelled", "{result}");
            assert!(project.path().join("ready").exists());
            thread::sleep(Duration::from_secs(1));
            assert!(!project.path().join("leaked").exists());
        });
    }
}
