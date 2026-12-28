use anyhow::{Context, Result, ensure};
use clap::{Parser, Subcommand};
use propolis::{
    Workspace, desktop,
    transport::{self, Client, MAX_REQUEST, RequestLine},
};
use serde_json::{Value, json};
use std::{
    env, fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    process::ExitCode,
    sync::Arc,
};

#[derive(Parser)]
#[command(
    version,
    about,
    arg_required_else_help = true,
    after_help = "Use trusted local projects and programs only. Lean and experiments execute with your user privileges. In-memory mode isolates records, not code execution.\n\nPersistent operations automatically connect to the project's local service. If your shell reaps background processes, keep 'propolis serve' running in another terminal."
)]
struct Cli {
    /// Lean project directory. Defaults to the nearest project or the current directory.
    #[arg(short = 'p', long, global = true)]
    project: Option<PathBuf>,
    /// Default author for workspace requests. An explicit request agent takes precedence.
    #[arg(short = 'a', long, global = true)]
    agent: Option<String>,
    /// Keep this client's records in memory for its lifetime.
    #[arg(long, global = true)]
    memory: bool,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Create a project directory and add a Lean pin if missing.
    Init { dir: Option<PathBuf> },
    /// Show example requests and workspace conventions.
    Guide,
    /// Report the selected Lean environment and project service.
    Doctor {
        /// Replay an end-to-end proof in memory against this project.
        #[arg(long)]
        check: bool,
    },
    /// Print the JSON request schema used by MCP.
    Schema,
    /// Read one JSON request per line on stdin, returning replies in order.
    Agent,
    /// Start an MCP stdio server exposing propolis_run.
    Mcp,
    /// Print an MCP client configuration for this project and agent.
    Config,
    /// Send one JSON object, from the command line or stdin (-).
    Request {
        #[arg(default_value = "-")]
        json: String,
    },
    /// List investigations.
    List,
    /// Show an investigation's current research context.
    Status { root: Option<String> },
    /// Keep the persistent workspace service running in this terminal.
    Serve {
        #[arg(long, hide = true)]
        auto: bool,
    },
    /// Stop the local service for this project and cancel its running work.
    Stop,
    /// Run a small end-to-end research investigation in memory.
    Demo,
    /// Open the read-only Windows desktop.
    Ui {
        /// Save an offscreen view to a PNG and exit.
        #[arg(long)]
        capture: Option<PathBuf>,
    },
}

fn print_json(value: &Value) -> Result<()> {
    let mut out = io::stdout().lock();
    writeln!(out, "{value}")?;
    out.flush()?;
    Ok(())
}

fn default_project() -> Result<PathBuf> {
    let cwd = env::current_dir()?;
    for dir in cwd.ancestors() {
        if [
            ".propolis/workspace.sqlite3",
            "lean-toolchain",
            "lakefile.lean",
            "lakefile.toml",
        ]
        .iter()
        .any(|name| dir.join(name).is_file())
        {
            return Ok(dir.to_path_buf());
        }
    }
    Ok(cwd)
}

// Path::serialize can fail for non-Unicode OS paths. A path passed directly
// to json! would panic, and init would have already modified the project.
fn json_path(path: &Path) -> Result<Value> {
    serde_json::to_value(path).context("Path must be valid UTF-8 to use it in JSON")
}

fn init(project: &Path) -> Result<()> {
    let name = json_path(&std::path::absolute(project)?)?;
    fs::create_dir_all(project)?;
    let path = project.join("lean-toolchain");
    let created = match fs::File::create_new(&path) {
        Ok(mut pin) => {
            writeln!(pin, "{}", include_str!("../lean-toolchain").trim())?;
            vec!["lean-toolchain"]
        }
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
            ensure!(
                !fs::read_to_string(&path)?.trim().is_empty(),
                "Empty lean-toolchain"
            );
            vec![]
        }
        Err(e) => return Err(e.into()),
    };
    print_json(&json!({"project":name,"created":created}))
}

fn config(project: &Path, agent: Option<String>, memory: bool) -> Result<()> {
    let mut args = vec![
        json!("mcp"),
        json!("--project"),
        json_path(&std::path::absolute(project)?)?,
    ];
    if memory {
        args.push(json!("--memory"));
    }
    if let Some(agent) = agent {
        args.extend([json!("--agent"), json!(agent)]);
    }
    let value = json!({"mcpServers":{"propolis-workspace":{
        "command":json_path(&env::current_exe()?)?,"args":args
    }}});
    writeln!(
        io::stdout().lock(),
        "{}",
        serde_json::to_string_pretty(&value)?
    )?;
    Ok(())
}

fn decode(text: String) -> Result<Value> {
    let mut data = text.into_bytes();
    if data == b"-" {
        data.clear();
        io::stdin()
            .lock()
            .take(MAX_REQUEST as u64 + 1)
            .read_to_end(&mut data)?;
    }
    ensure!(
        data.len() <= MAX_REQUEST,
        "Request exceeds {MAX_REQUEST} bytes"
    );
    serde_json::from_slice(data.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&data))
        .context("Invalid JSON request")
}

fn in_memory_demo(project: &Path) -> Result<Value> {
    let workspace = Workspace::open(&transport::project_path(project)?, true)?;
    let result = propolis::demo(&workspace);
    workspace.shutdown();
    result
}

fn doctor(project: &Path, check: bool) -> Result<()> {
    let project = transport::project_path(project)?;
    let toolchain = match fs::read_to_string(project.join("lean-toolchain")) {
        Ok(pin) => pin,
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            include_str!("../lean-toolchain").to_owned()
        }
        Err(err) => return Err(err.into()),
    };
    let mut report = json!({
        "propolis":env!("CARGO_PKG_VERSION"),
        "project":json_path(&project)?,
        "toolchain":toolchain.trim(),
        "database":project.join(".propolis/workspace.sqlite3").is_file(),
        "environment":propolis::lean::fingerprint(&project)?,
        "leanChecked":false
    });
    report["serviceRunning"] = json!(transport::service_running(&project)?);
    if check {
        let mut result = in_memory_demo(&project)?;
        report["verification"] = result["verification"].take();
        report["leanChecked"] = json!(true);
    }
    print_json(&report)
}

fn json_lines(client: &Client) -> Result<()> {
    for line in transport::request_lines(io::stdin().lock()) {
        let result = match line? {
            RequestLine::Message(q) => client.call(q),
            RequestLine::TooLarge => Err(anyhow::anyhow!("Request exceeds {MAX_REQUEST} bytes")),
            RequestLine::Invalid(err) => Err(err).context("Invalid JSON request"),
        };
        let answer =
            result.unwrap_or_else(|err| json!({"status":"error","error":format!("{err:#}")}));
        print_json(&answer)?;
    }
    Ok(())
}

fn one(client: &Client, command: Command) -> Result<()> {
    let q = match command {
        Command::Request { json } => decode(json)?,
        Command::List => json!({"op":"list"}),
        Command::Status { root: Some(root) } => json!({"op":"context","root":root}),
        Command::Status { root: None } => json!({}),
        _ => unreachable!(),
    };
    let answer = client.call(q)?;
    print_json(&answer)
}

fn run(cli: Cli) -> Result<()> {
    if cli.memory {
        ensure!(
            !matches!(
                cli.command,
                Command::Serve { .. } | Command::Stop | Command::Init { .. } | Command::Ui { .. }
            ),
            "This command requires a persistent project"
        );
    }
    if let Command::Init { dir } = cli.command {
        ensure!(
            dir.is_none() || cli.project.is_none(),
            "Specify only one project directory"
        );
        return init(&dir.or(cli.project).unwrap_or(env::current_dir()?));
    }
    let project = match cli.project {
        Some(path) => path,
        None => default_project()?,
    };
    match cli.command {
        Command::Guide => print_json(&propolis::guide()),
        Command::Doctor { check } => doctor(&project, check),
        Command::Schema => print_json(&propolis::schema()),
        Command::Config => config(&project, cli.agent, cli.memory),
        Command::Ui { capture } => desktop::launch(&project, capture.as_deref()),
        Command::Serve { auto } => transport::serve(&project, auto),
        Command::Stop => print_json(&transport::stop(&project)?),
        Command::Demo => print_json(&in_memory_demo(&project)?),
        command => {
            let client = Client::new(&project, cli.memory, cli.agent)?;
            let client = Arc::new(if cli.memory {
                client
            } else {
                client.with_autostart(env::current_exe()?)
            });
            let result = match command {
                Command::Agent => json_lines(&client),
                Command::Mcp => transport::mcp_stdio(client.clone()),
                other => one(&client, other),
            };
            client.shutdown();
            result
        }
    }
}

#[cfg(windows)]
fn private_stdio() {
    // A detached service must not inherit a CLI client's original pipe ends.
    // Otherwise wait_with_output() can wait until the service's idle timeout
    // even though the CLI process has already exited.
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::{HANDLE_FLAG_INHERIT, SetHandleInformation};
    for raw in [
        io::stdin().as_raw_handle(),
        io::stdout().as_raw_handle(),
        io::stderr().as_raw_handle(),
    ] {
        // SAFETY: These borrowed standard handles remain owned by the process.
        // Unattached consoles may have no handle; in that case there is
        // nothing to make non-inheritable.
        unsafe {
            SetHandleInformation(raw, HANDLE_FLAG_INHERIT, 0);
        }
    }
}

fn main() -> ExitCode {
    #[cfg(windows)]
    private_stdio();
    let cli = Cli::parse();
    let startup = matches!(cli.command, Command::Serve { auto: true });
    let shell = matches!(
        cli.command,
        Command::Request { .. }
            | Command::Init { .. }
            | Command::List
            | Command::Status { .. }
            | Command::Stop
            | Command::Doctor { .. }
            | Command::Demo
    );
    match run(cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            if startup {
                let _ = writeln!(
                    io::stdout(),
                    "{}",
                    format!("{err:#}").chars().take(900).collect::<String>()
                );
            } else if shell {
                let _ = print_json(&json!({"status":"error","error":format!("{err:#}")}));
            } else {
                let _ = writeln!(io::stderr(), "Propolis: {err:#}");
            }
            ExitCode::FAILURE
        }
    }
}
