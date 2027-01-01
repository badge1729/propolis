//! Explicit, trusted local experiments. Time, output and process lifetime are
//! bounded here. A process group is not an isolation boundary for untrusted code.
use crate::{
    digest,
    process::{Deadline as Budget, Group, Phase},
    store::{Outcome, WorkerResult},
};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    env,
    io::{self, Read, Seek, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::atomic::AtomicBool,
    time::{Duration, Instant},
};
#[cfg(test)]
use std::{sync::atomic::Ordering, thread};

pub(crate) const DEFAULT_OUTPUT: u64 = 256 * 1024;
pub(crate) const DEFAULT_TIME: u64 = 30_000;
pub(crate) const MAX_OUTPUT: u64 = 16 * 1024 * 1024;
pub(crate) const MAX_TIME: u64 = 7 * 24 * 60 * 60 * 1000;

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct Program<'a> {
    language: &'a str,
    source: &'a str,
    #[serde(default = "default_time")]
    timeout_ms: u64,
    #[serde(default = "default_output")]
    output_limit: u64,
}
fn default_time() -> u64 {
    DEFAULT_TIME
}
fn default_output() -> u64 {
    DEFAULT_OUTPUT
}

const INPUT_ENCODING: &str = "json-exact";

fn invocation(request: &Value) -> Result<(Program<'_>, &[Value])> {
    let program = <Program as serde::Deserialize>::deserialize(request)?;
    ensure!(
        (1..=MAX_TIME).contains(&program.timeout_ms),
        "timeoutMs must be an integer between 1 and {MAX_TIME}"
    );
    ensure!(
        (1..=MAX_OUTPUT).contains(&program.output_limit),
        "outputLimit must be an integer between 1 and {MAX_OUTPUT}"
    );
    let inputs = match request.get("inputs") {
        None => &[][..],
        Some(Value::Array(a)) => a.as_slice(),
        _ => bail!("Expected pinned inputs as an array"),
    };
    ensure!(
        inputs.is_empty() || !matches!(program.language, "gp" | "z3"),
        "{} accepts self-contained source only. Use Python for JSON inputs.",
        program.language
    );
    Ok((program, inputs))
}

fn matches_stdin(inputs: &[Value], hash: &Value, legacy: bool) -> Result<bool> {
    if *hash == crate::json_digest(inputs)? {
        return Ok(true);
    }
    // Only the first (statement) input can carry a witness. Borrow all
    // other snapshots, which can include large prior program outputs.
    if legacy
        && let Some((first, rest)) = inputs.split_first()
        && let Some(old) = first
            .get("witness")
            .and_then(crate::compat::reloaded_witness)
    {
        let mut first = first.clone();
        first["witness"] = old;
        let original: Vec<_> = std::iter::once(&first).chain(rest).collect();
        return Ok(*hash == crate::json_digest(&original)?);
    }
    Ok(false)
}

/// Historical output is reusable input. Check its original invocation without
/// executing any code or substituting today's dependencies.
pub(crate) fn validate_run<'a>(
    request: &'a Value,
    result: &crate::store::WorkerResult,
    record: Option<&crate::Record>,
) -> Result<&'a [Value]> {
    let (program, inputs) = invocation(request)?;
    let fields = &result.diagnostics;
    let env = fields
        .get("environment")
        .context("Missing program environment")?;
    let legacy = env.get("inputEncoding").is_none();
    ensure!(
        result.error.is_none()
            && fields.get("evidence").is_some_and(|v| v == "experimental")
            && fields.get("phase").is_some_and(|v| v == "execute")
            && fields.get("exitCode").is_some_and(|v| v == 0)
            && env["language"] == program.language
            && env["outputLimit"] == program.output_limit
            && env["timeoutMs"] == program.timeout_ms
            && env["sourceHash"] == digest(program.source)
            && (legacy || env["inputEncoding"] == INPUT_ENCODING)
            && matches_stdin(inputs, &env["inputsHash"], legacy)?,
        "Program receipt differs from the completed run"
    );
    if let Some(record) = record {
        let witness = inputs.first().and_then(|input| input.get("witness"));
        ensure!(
            record.kind() == crate::Kind::Program
                && record.language() == program.language
                && record.content == program.source
                && request.get("scope").and_then(Value::as_str).unwrap_or("") == record.scope
                && (record.witness() == witness
                    || legacy
                        && witness.is_some()
                        && record
                            .witness()
                            .and_then(crate::compat::reloaded_witness)
                            .as_ref()
                            == witness),
            "Program submission differs from the saved revision"
        );
    }
    Ok(inputs)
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
    let (file, suffix) = match language {
        "python" | "sympy" => {
            let default = if cfg!(windows) { "python" } else { "python3" };
            (
                env::var_os("PROPOLIS_PYTHON").unwrap_or_else(|| default.into()),
                ".py",
            )
        }
        "javascript" => ("node".into(), ".mjs"),
        "shell" if cfg!(windows) => ("powershell".into(), ".ps1"),
        "shell" => return Ok(("/bin/sh".into(), ".sh")),
        "rust" => ("rustc".into(), ".rs"),
        "sage" => ("sage".into(), ".py"),
        "gp" => ("gp".into(), ".gp"),
        "z3" => ("z3".into(), ".smt2"),
        _ => bail!("Unsupported language {language}"),
    };
    let path = env::var_os("PATH").unwrap_or_default();
    Ok((resolve(file.into(), env::split_paths(&path))?, suffix))
}

fn resolve(mut file: PathBuf, dirs: impl Iterator<Item = PathBuf>) -> Result<PathBuf> {
    ensure!(
        !file.as_os_str().is_empty(),
        "PROPOLIS_PYTHON cannot be empty"
    );
    if cfg!(windows) && file.extension().is_none() {
        file.set_extension("exe");
    }
    if file.file_name() != Some(file.as_os_str()) {
        // Probes and experiments change cwd. Keep a virtual environment's
        // symlink intact so Python still recognizes the selected environment.
        let path = std::path::absolute(file)?;
        ensure!(path.is_file(), "Cannot find interpreter {}", path.display());
        return Ok(path);
    }
    for dir in dirs {
        // The Microsoft Store stub may precede a working Python interpreter.
        if cfg!(windows)
            && file.as_os_str().eq_ignore_ascii_case("python.exe")
            && dir
                .file_name()
                .is_some_and(|x| x.eq_ignore_ascii_case("WindowsApps"))
        {
            continue;
        }
        let path = dir.join(&file);
        if path.is_absolute() && path.is_file() {
            return Ok(path);
        }
    }
    bail!("Cannot find {} on PATH", file.display())
}

fn stream_hash(mut file: impl Read, budget: &Budget) -> Result<String> {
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

#[derive(Default)]
struct Output {
    stdout: Vec<u8>,
    stderr: Vec<u8>,
    exit_code: Option<i32>,
}

impl Output {
    fn execute(&mut self, command: &mut Command, budget: &Budget, limit: usize) -> Result<()> {
        let exit = Group::run(command, budget, |err, bytes| {
            let remaining = limit - self.stdout.len() - self.stderr.len();
            let dest = if err {
                &mut self.stderr
            } else {
                &mut self.stdout
            };
            dest.extend_from_slice(&bytes[..bytes.len().min(remaining)]);
            ensure!(bytes.len() <= remaining, "Output exceeded {limit} bytes");
            Ok(())
        })?;
        self.exit_code = exit.code();
        ensure!(exit.success(), "Process failed ({exit})");
        Ok(())
    }
}

// A one-byte marker preserves every valid suffix without exceeding the
// combined stdout/stderr budget, even when a single byte is malformed.
fn text(bytes: &[u8]) -> (String, bool) {
    let mut text = String::with_capacity(bytes.len());
    let mut replaced = false;
    for chunk in bytes.utf8_chunks() {
        text.push_str(chunk.valid());
        if !chunk.invalid().is_empty() {
            text.push('?');
            replaced = true;
        }
    }
    (text, replaced)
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
    Ok(text(banner).0.trim().to_owned())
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
                    end: Instant::now() + Duration::from_secs(5),
                    phase: Phase::Program(5_000),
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
    Ok(execute(project, request, cancel)?.into_wire())
}

pub(crate) fn execute(
    project: &Path,
    request: &Value,
    cancel: &AtomicBool,
) -> Result<WorkerResult> {
    let (
        Program {
            language,
            source,
            timeout_ms,
            output_limit,
        },
        inputs,
    ) = invocation(request)?;
    let output_limit = output_limit as usize;
    let budget = Budget {
        cancel,
        end: Instant::now() + Duration::from_millis(timeout_ms),
        phase: Phase::Program(timeout_ms),
    };
    let mut meta = json!({
        "language":language, "timeoutMs":timeout_ms, "outputLimit":output_limit,
        "os":env::consts::OS, "arch":env::consts::ARCH, "project":project.to_string_lossy(),
        "sourceHash":digest(source), "inputEncoding":INPUT_ENCODING
    });
    let mut out = Output::default();
    let mut phase = "prepare";
    let attempt = (|| -> Result<()> {
        budget.check()?;
        // A seekable stdin avoids blocked writer threads when a program
        // ignores its input. Hash the actual file without another full copy.
        let stdin = if matches!(language, "gp" | "z3") {
            // GP continues reading commands after a script.
            meta["inputsHash"] = digest(b"[]").into();
            Stdio::null()
        } else {
            let mut data = tempfile::tempfile()?;
            let mut writer = io::BufWriter::new(&mut data);
            serde_json::to_writer(&mut writer, inputs)?;
            writer.flush()?;
            drop(writer);
            data.rewind()?;
            meta["inputsHash"] = stream_hash(&mut data, &budget)?.into();
            data.rewind()?;
            Stdio::from(data)
        };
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
            meta["binaryHash"] = stream_hash(file, &budget)?.into();
        }
        budget.check()?;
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
    let status = if attempt.is_ok() {
        Outcome::Finished
    } else {
        Outcome::Failed
    };
    let mut result = WorkerResult::terminal(status, attempt.err().map(|e| format!("{e:#}")));
    let fields = &mut result.diagnostics;
    fields.insert("evidence".into(), "experimental".into());
    fields.insert("environment".into(), meta);
    fields.insert("phase".into(), phase.into());
    fields.insert("exitCode".into(), out.exit_code.into());
    for (name, bytes) in [("output", out.stdout), ("stderr", out.stderr)] {
        let (value, replaced) = text(&bytes);
        fields.insert(name.into(), value.into());
        if replaced {
            fields.insert(
                "warning".into(),
                "Invalid UTF-8 in program output was replaced with '?'.".into(),
            );
        }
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
    fn interpreter_paths_are_fixed_before_changing_the_child_directory() -> Result<()> {
        let cwd = env::current_dir()?;
        let dir = tempfile::tempdir_in(&cwd)?;
        let tool = dir
            .path()
            .join(format!("python{}", env::consts::EXE_SUFFIX));
        #[cfg(unix)]
        std::os::unix::fs::symlink(env::current_exe()?, &tool)?;
        #[cfg(windows)]
        std::fs::write(&tool, [])?;
        let relative = tool.strip_prefix(cwd)?.to_owned();
        assert_eq!(resolve(relative, std::iter::empty())?, tool);
        assert_eq!(
            resolve("python".into(), [dir.path().to_owned()].into_iter())?,
            tool
        );
        assert!(resolve(PathBuf::new(), std::iter::empty()).is_err());
        Ok(())
    }

    #[test]
    fn stream_hash_checks_the_budget_on_interrupted_reads() {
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
            end: Instant::now() + Duration::from_secs(1),
            phase: Phase::Program(1000),
        };
        let bytes = vec![42; 16_385];
        assert_eq!(stream_hash(&bytes[..], &budget).unwrap(), digest(bytes));
        let error = stream_hash(Interrupt(&cancel), &budget).unwrap_err();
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
        assert!(result.get("warning").is_none());
    }

    #[test]
    fn invalid_utf8_preserves_the_answer_within_the_byte_limit() {
        assert_eq!(text("∀ α ≤ β".as_bytes()), ("∀ α ≤ β".to_owned(), false));
        assert_eq!(text(b"\xff42"), ("?42".to_owned(), true));
        let source = if cfg!(windows) {
            "[Console]::OpenStandardError().Write([byte[]](255,52,50),0,3)"
        } else {
            r"printf '\37742' >&2"
        };
        let result = execute(json!({"language":"shell","source":source,"outputLimit":3}));
        assert_eq!(result["status"], "finished", "{result}");
        assert_eq!(result["stderr"], "?42");
        assert!(result["warning"].as_str().unwrap().contains("UTF-8"));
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
            let mut request = json!({"language":language,"source":source,"inputs":inputs});
            let result = execute(request.clone());
            assert_eq!(result["status"], "finished", "{result}");
            assert_eq!(result["evidence"], "experimental");
            assert_eq!(result["output"].as_str().unwrap().trim(), "12");
            assert_eq!(
                result["environment"]["inputsHash"],
                digest(serde_json::to_vec(&inputs).unwrap())
            );
            assert_eq!(result["environment"]["sourceHash"], digest(source));
            let mut receipt: crate::store::WorkerResult = serde_json::from_value(result).unwrap();
            validate_run(&request, &receipt, None).unwrap();
            request["inputs"][0]["revision"] = json!(13);
            assert!(validate_run(&request, &receipt, None).is_err());
            request["inputs"] = inputs;
            receipt.diagnostics.insert("exitCode".into(), json!(7));
            assert!(validate_run(&request, &receipt, None).is_err());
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
