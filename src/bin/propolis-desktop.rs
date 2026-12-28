//! Independent desktop launcher. Updating the monitor never replaces the
//! executable used by active agents and their project services.
use anyhow::Result;
use clap::Parser;
use std::path::PathBuf;

#[derive(Parser)]
#[command(version, about = "Follow Propolis projects without starting a writer")]
struct Options {
    /// Prefer this project on startup, if it has an investigation.
    #[arg(long, default_value = ".")]
    project: PathBuf,
    /// Also list workspaces under this trusted research directory.
    #[arg(long)]
    library: Option<PathBuf>,
}

fn main() -> Result<()> {
    let options = Options::parse();
    propolis::desktop::watch(&options.project, options.library.as_deref(), None)
}
