//! where-is-my-mem: a terminal disk usage analyzer inspired by WinDirStat.

mod app;
mod docker;
mod extensions;
mod format;
mod links;
mod scan;
mod tree;
mod treemap;
mod ui;

use std::io;
use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use clap::Parser;
use ratatui::crossterm::event::{DisableMouseCapture, EnableMouseCapture};
use ratatui::crossterm::execute;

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

    /// Leave the mouse to the terminal, e.g. to select text, instead of
    /// using it to navigate
    #[arg(long)]
    no_mouse: bool,
}

/// Mouse reporting stays on in the terminal until it is turned off, even
/// after the program exits, so it is tied to a guard. The guard is also
/// dropped while unwinding from a panic.
struct MouseCapture;

impl MouseCapture {
    fn enable() -> io::Result<Self> {
        execute!(io::stdout(), EnableMouseCapture)?;
        Ok(MouseCapture)
    }
}

impl Drop for MouseCapture {
    fn drop(&mut self) {
        let _ = execute!(io::stdout(), DisableMouseCapture);
    }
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
    ratatui::run(|terminal| {
        let _mouse = (!cli.no_mouse).then(MouseCapture::enable).transpose()?;
        app.run(terminal)
    })
}
