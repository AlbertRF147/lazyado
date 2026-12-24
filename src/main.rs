use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use clap::Parser;

use lazyado::backend::Backend;
use lazyado::ui::{self, Opts};

/// Review Azure DevOps pull requests in the terminal.
#[derive(Parser)]
#[command(version)]
struct Cli {
    /// Azure DevOps organization
    #[arg(long)]
    org: Option<String>,
    /// Project name
    #[arg(long)]
    project: Option<String>,
    /// Repository name
    #[arg(long)]
    repo: Option<String>,
    /// Open this pull request directly
    #[arg(long)]
    pr: Option<u64>,
    /// Local clone used for go-to-definition and the editor
    #[arg(long)]
    repo_path: Option<PathBuf>,
    /// Use built-in sample data instead of Azure DevOps
    #[arg(long)]
    demo: bool,
    /// Seconds between refreshes of the open pull request (0 disables)
    #[arg(long, default_value_t = 30)]
    poll: u64,
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let backend: Arc<dyn Backend> = if cli.demo {
        Arc::new(lazyado::demo::DemoBackend::new())
    } else {
        Arc::from(lazyado::ado::connect()?)
    };
    ui::run(
        backend,
        Opts {
            org: cli.org,
            project: cli.project,
            repo: cli.repo,
            pr: cli.pr,
            repo_path: cli.repo_path,
            demo: cli.demo,
            poll: (cli.poll > 0).then(|| Duration::from_secs(cli.poll)),
        },
    )
}
