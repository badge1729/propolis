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

mod setup;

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

#[derive(clap::Args)]
struct Session {
    /// Default investigation for this client. An explicit request root takes precedence.
    #[arg(long, conflicts_with = "memory")]
    root: Option<uuid::Uuid>,
}

#[derive(clap::Args)]
struct Start {
    /// Start or resume by title. An exact match always resumes.
    #[arg(conflicts_with = "root")]
    objective: Option<String>,
    /// Create a separate investigation despite a similar title.
    #[arg(long, requires = "objective")]
    distinct: bool,
    #[command(flatten)]
    session: Session,
}

#[derive(Subcommand)]
enum Command {
    /// Create a project directory and add a Lean pin if missing.
    Init { dir: Option<PathBuf> },
    /// Start or resume an investigation by exact title. With no title, show current work.
    Open(Start),
    /// Set up an optional tool for the current user.
    Setup { tool: setup::Tool },
    /// Replace this installation with a checksum-verified GitHub release.
    Update {
        /// Pin a particular release instead of using the latest.
        #[arg(long)]
        version: Option<String>,
        /// Restore the previous local executable without downloading anything.
        #[arg(long, conflicts_with = "version")]
        rollback: bool,
        #[arg(long, hide=true, conflicts_with_all=["version","rollback"])]
        automatic: bool,
    },
    #[command(hide = true)]
    InstallChannel { channel: String },
    /// Show example requests and workspace conventions.
    Guide,
    #[command(hide = true)]
    HistoryDigest,
    /// Snapshot this project including private history and research output.
    Pack {
        #[arg(short, long)]
        output: Option<PathBuf>,
    },
    /// Inspect a .prop archive without running code.
    Inspect { archive: PathBuf },
    /// Restore an archive into a new directory.
    Restore {
        archive: PathBuf,
        destination: PathBuf,
    },
    /// Validate a project, archive or publication. No code runs by default.
    Verify {
        path: Option<PathBuf>,
        /// Allow Lean and Lake to execute trusted project code with your privileges.
        #[arg(long)]
        trust: bool,
        /// Require fresh resolution of this original objective. Implies no permission to execute.
        #[arg(long, requires = "trust")]
        require_resolved: Option<uuid::Uuid>,
    },
    /// Report the selected Lean environment and project service.
    Doctor {
        /// Display findings as text instead of JSON.
        #[arg(long)]
        human: bool,
        /// Replay an end-to-end proof in memory against this project.
        #[arg(long)]
        check: bool,
    },
    /// Print the request field overview. Use request with op=schema and for=OP for exact constraints.
    Schema,
    /// Read JSON Lines. A title returns context immediately. With --root, send {} to read context.
    Agent(Start),
    /// Serve Propolis tools over MCP stdio. --project pins a single trusted directory.
    Mcp(Session),
    /// Print an MCP client configuration for this project and agent.
    Config(Session),
    /// Send one JSON object, from the command line or stdin (-).
    Request {
        #[command(flatten)]
        session: Session,
        #[arg(default_value = "-")]
        json: String,
    },
    /// Certify a Lean proof or refutation of the original conjecture and save its source and receipt.
    Finalize {
        /// Saved proof ID, for example '@3'.
        id: String,
        /// Require this revision to still be current.
        #[arg(long)]
        revision: Option<i64>,
        /// Saved Markdown manuscript ID. Include a PDF, editable TeX and a Lean project.
        #[arg(long)]
        paper: Option<String>,
        #[arg(long, requires = "paper")]
        paper_revision: Option<i64>,
        #[arg(long,requires="paper",value_parser=["paper","palomar"])]
        format: Option<String>,
        /// JSON publication metadata file, read locally by this client.
        #[arg(long, requires = "paper")]
        metadata: Option<PathBuf>,
        /// Lean execution time limit in milliseconds.
        #[arg(long)]
        timeout_ms: Option<u64>,
        #[command(flatten)]
        session: Session,
    },
    /// Show active projects for this installation without starting services.
    Sessions {
        /// Include recently opened projects with no running service.
        #[arg(long)]
        recent: bool,
    },
    /// List investigations in this project.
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
    /// Open the workspace viewer.
    Ui {
        /// Enable or disable opening the viewer on the first agent use per sign-in.
        #[cfg(all(windows, target_arch = "x86_64"))]
        #[arg(long, value_parser = ["on", "off"], conflicts_with_all = ["capture","library","root","automatic"])]
        auto: Option<String>,
        #[cfg(all(windows, target_arch = "x86_64"))]
        #[arg(long, hide = true)]
        automatic: bool,
        /// Follow this investigation in the selected project.
        #[arg(long)]
        root: Option<uuid::Uuid>,
        /// Include projects under this trusted research directory.
        #[arg(long)]
        library: Option<PathBuf>,
        /// Save an offscreen view to a PNG and exit (Windows x64).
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

// One persistent project per user. The existing root UUID and title index
// already isolate investigations. Never put a .propolis marker in HOME.
fn personal_project() -> Result<PathBuf> {
    let home = env::home_dir()
        .filter(|path| path.is_absolute())
        .context("Cannot find a home directory. Set PROPOLIS_WORKSPACES to a project directory.")?;
    let project = home.join(".local/share/propolis/workspace");
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder
        .recursive(true)
        .create(&project)
        .with_context(|| format!("Creating default project {}", project.display()))?;
    Ok(project)
}

fn default_project(plugin: Option<&Path>) -> Result<PathBuf> {
    let cwd = env::current_dir()?;
    if let Some(plugin) = plugin {
        if let Some(host) = env::var_os("CLAUDE_PROJECT_DIR").filter(|v| !v.is_empty()) {
            let host = PathBuf::from(host);
            ensure!(host.is_absolute(), "CLAUDE_PROJECT_DIR must be absolute");
            if !transport::project_path(&host)?.starts_with(plugin) {
                return Ok(host);
            }
        }
        // Do not walk past a plugin cache into its enclosing repository.
        if transport::project_path(&cwd)?.starts_with(plugin) {
            return personal_project();
        }
    }
    for dir in cwd.ancestors() {
        // A missing database may still have recoverable history. Never
        // redirect commands past that project to a parent investigation.
        if !matches!(dir.join(".propolis").symlink_metadata(), Err(e) if e.kind() == io::ErrorKind::NotFound)
            || ["lean-toolchain", "lakefile.lean", "lakefile.toml"]
                .iter()
                .any(|name| dir.join(name).is_file())
        {
            return Ok(dir.to_path_buf());
        }
    }
    if plugin.is_some() {
        return match cwd.ancestors().find(|p| p.join(".git").exists()) {
            Some(dir) => Ok(dir.to_path_buf()),
            None => personal_project(),
        };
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
            propolis::lean::toolchain(project)?;
            vec![]
        }
        Err(e) => return Err(e.into()),
    };
    print_json(&json!({"project":name,"created":created}))
}

fn config(project: &Path, agent: Option<String>, memory: bool, session: Session) -> Result<()> {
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
    if let Some(root) = session.root {
        args.extend([json!("--root"), json!(root)]);
    }
    let value = json!({"mcpServers":{"propolis":{
        "command":json_path(&env::current_exe()?)?,"args":args
    }}});
    writeln!(
        io::stdout().lock(),
        "{}",
        serde_json::to_string_pretty(&value)?
    )?;
    Ok(())
}

fn decode(input: impl Read) -> Result<Value> {
    let mut data = Vec::new();
    input.take(MAX_REQUEST as u64 + 1).read_to_end(&mut data)?;
    ensure!(
        data.len() <= MAX_REQUEST,
        "Request exceeds {MAX_REQUEST} bytes"
    );
    serde_json::from_slice(data.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&data))
        .context("Invalid JSON request")
}

fn in_memory_demo(project: &Path) -> Result<Value> {
    propolis::demo(&Workspace::open(&transport::project_path(project)?, true)?)
}

fn doctor(project: &Path, check: bool, human: bool) -> Result<ExitCode> {
    let project = transport::project_path(project)?;
    let mut report = propolis::portable::diagnose(&project)?;
    let mut code = ExitCode::SUCCESS;
    if check {
        match in_memory_demo(&project) {
            Ok(mut result) => {
                report["verification"] = result["verification"].take();
                report["leanChecked"] = json!(true);
            }
            Err(err) => {
                code = ExitCode::FAILURE;
                let failure = propolis::diagnostic(err);
                report["status"] = failure["status"].clone();
                report["error"] = failure["error"].clone();
                report["findings"].as_array_mut().context("Missing diagnostics")?.push(
                    json!({"code":"replay","detail":failure["error"],"action":"Check the compiler and project dependencies before retrying."}));
            }
        }
    }
    if human {
        println!(
            "Propolis {} at {}\nProject {}\nLean {} | Service {}",
            env!("CARGO_PKG_VERSION"),
            report["executable"].as_str().unwrap_or_default(),
            project.display(),
            report["toolchain"].as_str().unwrap_or_default(),
            if report["catalogReadable"] == true {
                "connected"
            } else if report["serviceRunning"] == true {
                "running, catalog unavailable"
            } else {
                "inactive"
            }
        );
        if let Some(detail) = report["palomar"]["detail"].as_str() {
            println!("Optional Palomar export  {detail}");
        }
        for f in report["findings"].as_array().unwrap() {
            println!(
                "{}  {} {}",
                f["code"].as_str().unwrap_or_default(),
                f["detail"].as_str().unwrap_or_default(),
                f["action"].as_str().unwrap_or_default()
            );
        }
    } else {
        print_json(&report)?;
    }
    Ok(code)
}

fn json_lines(client: &Client) -> Result<()> {
    for line in transport::request_lines(io::stdin().lock()) {
        let result = match line? {
            RequestLine::Message(q) => client.call(q),
            RequestLine::TooLarge => Err(anyhow::anyhow!("Request exceeds {MAX_REQUEST} bytes")),
            RequestLine::Invalid(err) => Err(err).context("Invalid JSON request"),
        };
        let answer = result.unwrap_or_else(propolis::diagnostic);
        print_json(&answer)?;
    }
    Ok(())
}

fn run(cli: Cli) -> Result<ExitCode> {
    ensure!(
        !cli.memory
            || matches!(
                cli.command,
                Command::Agent(_)
                    | Command::Mcp(_)
                    | Command::Config(_)
                    | Command::Request { .. }
                    | Command::Guide
                    | Command::Schema
                    | Command::List
                    | Command::Status { .. }
                    | Command::Doctor { .. }
                    | Command::Demo
            ),
        "This command requires a persistent project"
    );
    let explicit = cli.project.is_some();
    let plugin = if matches!(cli.command, Command::Mcp(_)) {
        env::var_os("PROPOLIS_PLUGIN_ROOT")
            .map(|p| transport::project_path(Path::new(&p)))
            .transpose()?
    } else {
        None
    };
    let projects = if !explicit && !cli.memory && matches!(cli.command, Command::Mcp(_)) {
        env::var_os("PROPOLIS_WORKSPACES").map(|paths| env::split_paths(&paths).collect::<Vec<_>>())
    } else {
        None
    };
    let project = match (cli.project, &projects) {
        (Some(path), _) => path,
        (_, Some(paths)) => paths
            .first()
            .context("No trusted project configured")?
            .clone(),
        _ if matches!(cli.command, Command::Init { .. }) => env::current_dir()?,
        _ if cli.memory => default_project(None)?,
        _ => default_project(plugin.as_deref())?,
    };
    #[cfg(all(windows, target_arch = "x86_64"))]
    let research = matches!(
        cli.command,
        Command::Open(_)
            | Command::Agent(_)
            | Command::Mcp(_)
            | Command::Request { .. }
            | Command::Finalize { .. }
    );
    let connect = |path: &Path| -> Result<Client> {
        let client = Client::new(path, cli.memory, cli.agent.clone())?;
        if let Some(dir) = &plugin {
            ensure!(
                !transport::project_path(path)?.starts_with(dir),
                "Choose a project outside the plugin directory"
            );
        }
        if cli.memory {
            Ok(client)
        } else {
            let client = client.with_autostart(env::current_exe()?);
            #[cfg(all(windows, target_arch = "x86_64"))]
            let client = if research {
                client.on_investigation(desktop::agent_opened)
            } else {
                client
            };
            Ok(client)
        }
    };
    let client = || connect(&project);
    let stream = matches!(cli.command, Command::Agent(_));
    match cli.command {
        Command::Agent(start) if start.objective.is_none() => {
            json_lines(&client()?.with_root(start.session.root))
        }
        Command::Init { dir } => {
            ensure!(
                dir.is_none() || !explicit,
                "Specify only one project directory"
            );
            init(dir.as_deref().unwrap_or(&project))
        }
        Command::Open(start) | Command::Agent(start) => {
            let request = if let Some(title) = start.objective {
                ensure!(!title.trim().is_empty(), "Give the investigation a title");
                let mut request = json!({"op":"open","objective":title});
                if start.distinct {
                    request["distinct"] = json!(true);
                }
                request
            } else {
                json!({})
            };
            // Check the paths returned in a persistent launch reply before
            // creating the directory or committing a new investigation.
            let executable = if cli.memory {
                None
            } else {
                json_path(&std::path::absolute(&project)?)?;
                let executable = json_path(&env::current_exe()?)?;
                fs::create_dir_all(&project)?;
                Some(executable)
            };
            let path = json_path(&transport::project_path(&project)?)?;
            let client = client()?.with_root(start.session.root);
            let mut context = client.call(request)?;
            context["project"] = path;
            // A historic root may be usable as an explicit JSON string but
            // impossible to round-trip through the CLI's UUID argument.
            let root = context["root"].as_str().and_then(|id| {
                id.parse::<uuid::Uuid>()
                    .ok()
                    .filter(|v| v.to_string() == id)
            });
            ensure!(
                !stream || root.is_some(),
                "Cannot bind this investigation to a UUID. Run 'propolis agent' without a title and send the root in each request."
            );
            if let Some(root) = root
                && let Some(executable) = executable
            {
                let args =
                    |command| json!([command, "--project", context["project"], "--root", root]);
                let (agent, ui) = (args("agent"), args("ui"));
                context["agentArgs"] = agent;
                context["uiArgs"] = ui;
                context["workspaceHint"] = json!(propolis::WORKSPACE_HINT);
                context["writingHint"] = json!(propolis::WRITING_HINT);
                context["executable"] = executable;
            }
            print_json(&context)?;
            if stream {
                json_lines(&client.with_root(root))?;
            }
            Ok(())
        }
        Command::InstallChannel { channel } => setup::configure(&channel),
        Command::Setup { tool } => print_json(&setup::install(tool, &project)?),
        Command::Update {
            version,
            rollback,
            automatic,
        } => print_json(&setup::update(version, rollback, &project, automatic)?),
        Command::Sessions { recent } => print_json(&transport::sessions(recent)?),
        Command::Guide => print_json(&propolis::guide()),
        Command::Doctor { check, human } => return doctor(&project, check, human),
        Command::HistoryDigest => {
            writeln!(
                io::stdout().lock(),
                "{}",
                propolis::portable::history_digest(&project)?
            )?;
            Ok(())
        }
        Command::Pack { output } => {
            let base = fs::canonicalize(&project)?;
            let name = base
                .file_name()
                .context("Choose a project directory")?
                .to_string_lossy();
            let out = output.unwrap_or_else(|| PathBuf::from(format!("{name}.prop")));
            print_json(&propolis::portable::pack(&base, &out)?)
        }
        Command::Inspect { archive } => print_json(&propolis::portable::inspect(&archive)?),
        Command::Restore {
            archive,
            destination,
        } => print_json(&propolis::portable::restore(&archive, &destination)?),
        Command::Verify {
            path,
            trust,
            require_resolved,
        } => {
            ensure!(
                !(explicit && path.is_some()),
                "Specify path or --project, not both"
            );
            let mut report = propolis::portable::verify(&path.unwrap_or(project), trust)?;
            if let Some(root) = require_resolved {
                let id = root.to_string();
                let passed = report["aborted"].is_null()
                    && report["objectives"].as_array().is_some_and(|items| {
                        items
                            .iter()
                            .any(|v| v["root"] == id && v["resolution"]["proof"].is_string())
                    });
                report["requiredObjective"] = json!({"root":id,"passed":passed});
                print_json(&report)?;
                return Ok(if passed {
                    ExitCode::SUCCESS
                } else {
                    ExitCode::FAILURE
                });
            }
            print_json(&report)?;
            if report["replay"] == "failed" || report["replay"] == "no proofs" {
                return Ok(ExitCode::FAILURE);
            }
            Ok(())
        }
        Command::Schema => print_json(&propolis::schema()),
        Command::Config(session) => config(&project, cli.agent, cli.memory, session),
        #[cfg(all(windows, target_arch = "x86_64"))]
        Command::Ui {
            auto: Some(value), ..
        } => {
            desktop::set_auto(value == "on")?;
            print_json(&json!({"auto":value}))
        }
        #[cfg(all(windows, target_arch = "x86_64"))]
        Command::Ui {
            automatic: true,
            root,
            ..
        } => desktop::open_automatic(&project, root),
        Command::Ui {
            capture,
            library,
            root,
            ..
        } => desktop::watch_selected(
            &project,
            library.as_deref(),
            capture.as_deref(),
            (explicit, root),
        ),
        Command::Serve { auto } => transport::serve(&project, auto),
        Command::Stop => print_json(&transport::stop(&project)?),
        Command::Demo => print_json(&in_memory_demo(&project)?),
        Command::Mcp(session) => {
            // The host chooses trusted directories. Never interpret tool input as a path.
            if let Some(paths) = projects {
                let clients = paths
                    .into_iter()
                    .map(|path| {
                        ensure!(
                            path.is_absolute(),
                            "PROPOLIS_WORKSPACES requires absolute directories"
                        );
                        Ok(Arc::new(connect(&path)?.with_root(session.root)))
                    })
                    .collect::<Result<Vec<_>>>()?;
                ensure!(
                    clients.len() == 1 || session.root.is_none(),
                    "Use --project with --root for multiple workspaces"
                );
                transport::mcp_workspaces(&clients)
            } else {
                transport::mcp_stdio(Arc::new(client()?.with_root(session.root)))
            }
        }
        Command::Request { json, session } => {
            let request = if json == "-" {
                decode(io::stdin().lock())?
            } else {
                decode(json.as_bytes())?
            };
            print_json(&client()?.with_root(session.root).call(request)?)
        }
        Command::Finalize {
            id,
            revision,
            paper,
            paper_revision,
            format,
            metadata,
            timeout_ms,
            session,
        } => {
            let mut request = json!({"op":"finalize","id":id});
            if let Some(id) = paper {
                request["paper"] = json!(id);
            }
            if let Some(rev) = paper_revision {
                request["paperRevision"] = json!(rev);
            }
            if let Some(fmt) = format {
                request["format"] = json!(fmt);
            }
            if let Some(path) = metadata {
                let file =
                    fs::File::open(&path).with_context(|| format!("Reading {}", path.display()))?;
                request["metadata"] = decode(file).context("Expected publication metadata JSON")?;
            }
            if let Some(revision) = revision {
                request["revision"] = json!(revision);
            }
            if let Some(timeout) = timeout_ms {
                request["timeoutMs"] = json!(timeout);
            }
            print_json(&client()?.with_root(session.root).call(request)?)
        }
        Command::List => print_json(&client()?.call(json!({"op":"list"}))?),
        Command::Status { root } => {
            let request = root.map_or(json!({}), |root| json!({"root":root}));
            print_json(&client()?.call(request)?)
        }
    }?;
    Ok(ExitCode::SUCCESS)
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

// Explorer passes a dropped directory as one absolute argument. Keep normal
// subcommands unambiguous even in a directory containing a "list" folder.
#[cfg(windows)]
fn windows_cli(args: &[std::ffi::OsString], interactive: bool) -> Cli {
    match args {
        [_] if interactive => Cli::parse_from(["propolis", "ui"]),
        [exe, path] if Path::new(path).is_absolute() && Path::new(path).is_dir() => {
            Cli::parse_from([exe.clone(), "ui".into(), "--project".into(), path.clone()])
        }
        _ => Cli::parse_from(args),
    }
}

#[cfg(windows)]
#[test]
fn explorer_opens_the_picker_or_the_dropped_project_without_starting_it() {
    let exe = std::ffi::OsString::from("propolis.exe");
    let dir = tempfile::tempdir().unwrap();
    let ui = windows_cli(std::slice::from_ref(&exe), true);
    assert!(matches!(ui.command, Command::Ui { .. }));
    assert!(ui.project.is_none());
    let ui = windows_cli(&[exe, dir.path().into()], true);
    assert!(matches!(ui.command, Command::Ui { .. }));
    assert_eq!(ui.project.as_deref(), Some(dir.path()));
    assert!(!dir.path().join(".propolis").exists());
}

fn main() -> ExitCode {
    #[cfg(windows)]
    let cli = {
        use std::io::IsTerminal;
        use windows_sys::Win32::System::Console::{
            FreeConsole, GetConsoleProcessList, GetStdHandle, STD_OUTPUT_HANDLE,
        };
        let args = env::args_os().collect::<Vec<_>>();
        // SAFETY: This only queries our own standard output handle.
        let detached = unsafe { GetStdHandle(STD_OUTPUT_HANDLE) }.is_null();
        private_stdio();
        let cli = windows_cli(
            &args,
            detached || (io::stdin().is_terminal() && io::stdout().is_terminal()),
        );
        // Older Windows versions ignore consoleAllocationPolicy. Release a
        // console created just for the viewer, leaving shell sessions alone.
        if !detached && args.len() <= 2 && matches!(cli.command, Command::Ui { .. }) {
            let mut pid = 0;
            // SAFETY: pid has space for one ID. Detach only our own process.
            unsafe {
                if GetConsoleProcessList(&mut pid, 1) == 1 {
                    FreeConsole();
                }
            }
        }
        cli
    };
    #[cfg(not(windows))]
    let cli = Cli::parse();
    if matches!(cli.command, Command::Mcp(_))
        && !cli.memory
        && let Some(result) = setup::managed::plugin()
    {
        return result.unwrap_or_else(|err| {
            eprintln!("{err:#}");
            ExitCode::FAILURE
        });
    }
    let session = if !cli.memory
        && matches!(
            cli.command,
            Command::Open(_)
                | Command::Agent(_)
                | Command::Mcp(_)
                | Command::Request { .. }
                | Command::Finalize { .. }
                | Command::Ui { .. }
        ) {
        match setup::managed::Session::enter() {
            Ok(session) => session,
            Err(err) => {
                eprintln!("{err:#}");
                return ExitCode::FAILURE;
            }
        }
    } else {
        None
    };
    let startup = matches!(cli.command, Command::Serve { auto: true });
    // Protocol streams own stdout. Ordinary commands return structured errors.
    let shell = !matches!(
        cli.command,
        Command::Agent(Start {
            objective: None,
            ..
        }) | Command::Mcp(_)
            | Command::Serve { .. }
            | Command::Ui { .. }
            | Command::Config(_)
            | Command::Guide
            | Command::Schema
    );
    match run(cli) {
        Ok(code) => {
            if code == ExitCode::SUCCESS
                && let Some(session) = session
            {
                session.finish();
            }
            code
        }
        Err(err) => {
            if startup {
                let _ = writeln!(
                    io::stdout(),
                    "{}",
                    format!("{err:#}").chars().take(900).collect::<String>()
                );
            } else if shell {
                let _ = print_json(&propolis::diagnostic(err));
            } else {
                let _ = writeln!(io::stderr(), "Propolis: {err:#}");
            }
            ExitCode::FAILURE
        }
    }
}
