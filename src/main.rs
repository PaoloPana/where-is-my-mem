//! where-is-my-mem: a terminal disk usage analyzer inspired by WinDirStat.

mod app;
mod docker;
mod extensions;
mod format;
mod i18n;
mod links;
mod scan;
mod settings;
mod tree;
mod treemap;
mod ui;

use std::io;
use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use clap::Parser;
use ratatui::crossterm::event::{DisableMouseCapture, EnableMouseCapture};
use ratatui::crossterm::execute;

use crate::app::{App, Status};
use crate::scan::ScanOptions;
use crate::settings::Settings;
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

    // A settings file that cannot be read is reported, not fatal: the
    // defaults are used, and saving from the dialog replaces it.
    let settings_path = settings::default_path();
    let (settings, settings_error) = match settings_path.as_deref().map(Settings::load) {
        Some(Ok(settings)) => (settings, None),
        Some(Err(e)) => (Settings::default(), Some(e)),
        None => (Settings::default(), None),
    };
    i18n::set_language(settings.language.resolve());

    let root = cli
        .path
        .canonicalize()
        .with_context(|| i18n::tr!("cannot open {}", cli.path.display()))?;
    if !root.is_dir() {
        bail!(i18n::tr!("{} is not a directory", root.display()));
    }
    let mode = if cli.apparent {
        SizeMode::Apparent
    } else {
        settings.size_mode
    };
    let opts = ScanOptions {
        cross_mounts: cli.cross_mounts,
    };
    let mut app = App::start(root, opts, mode, cli.threads, settings, settings_path)?;
    if let (Some(error), Some(path)) = (settings_error, &app.settings_path) {
        app.disk.status = Some(Status::Error(i18n::tr!(
            "Cannot read the settings in {}: {}; using the defaults",
            path.display(),
            error
        )));
    }
    ratatui::run(|terminal| {
        let _mouse = (!cli.no_mouse).then(MouseCapture::enable).transpose()?;
        app.run(terminal)
    })
}
