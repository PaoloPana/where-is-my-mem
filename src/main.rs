//! where-is-my-mem: a terminal disk usage analyzer inspired by WinDirStat.

mod app;
mod docker;
mod extensions;
mod format;
mod scan;
mod tree;
mod treemap;
mod ui;

use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use clap::Parser;

use crate::app::App;
use crate::scan::ScanOptions;
use crate::tree::SizeMode;

#[derive(Debug, Parser)]
#[command(
    version,
    about = "Disk usage analyzer for the terminal, inspired by WinDirStat"
)]
struct Cli {
    /// Directory to analyze
    #[arg(default_value = ".")]
    path: PathBuf,

    /// Also descend into directories mounted from other filesystems
    #[arg(long)]
    cross_mounts: bool,

    /// Measure apparent file sizes instead of disk usage (toggle with `a`)
    #[arg(long)]
    apparent: bool,

    /// Number of scanner threads [default: number of CPUs]
    #[arg(long, value_name = "N")]
    threads: Option<usize>,
}

fn main() -> Result<()> {
    let cli = Cli::parse();

    let root = cli
        .path
        .canonicalize()
        .with_context(|| format!("cannot open {}", cli.path.display()))?;
    if !root.is_dir() {
        bail!("{} is not a directory", root.display());
    }

    let mode = if cli.apparent {
        SizeMode::Apparent
    } else {
        SizeMode::Disk
    };
    let opts = ScanOptions {
        cross_mounts: cli.cross_mounts,
    };
    let app = App::start(root, opts, mode, cli.threads)?;
    ratatui::run(|terminal| app.run(terminal))
}
