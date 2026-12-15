# where-is-my-mem

A disk usage analyzer for the terminal, inspired by [WinDirStat](https://windirstat.net/):
a folder list, an extensions list and a treemap of what takes space on your disk (select
an extension to highlight all its files in the treemap), plus a
**Docker** tab that shows which images, containers, volumes and build cache can be
cleaned up.

![The Disk tab: folder list, extensions and treemap of a sample directory](docs/screenshots/disk.png)

![The jpg files highlighted in the treemap, everything else dimmed](docs/screenshots/highlight.png)

![The Docker tab: images by size, with the containers that use them](docs/screenshots/docker.png)

**Contents:** [Install](#how-to-install) · [Usage](#usage) · [Keys](#keys) ·
[Mouse](#mouse) · [Settings](#settings) · [Disk tab](#disk-tab) · [Docker tab](#docker-tab) ·
[Development](#development) · [Roadmap](#roadmap) ·
[Architecture](docs/ARCHITECTURE.md)

## How to install

### Linux and macOS

Installs the latest release into `~/.local/bin` (Linux x86_64, aarch64 and armv7; macOS
Intel and Apple silicon):

```bash
curl -fsSL https://raw.githubusercontent.com/PaoloPana/where-is-my-mem/main/install.sh | sh
```

or, with wget:

```bash
wget -qO- https://raw.githubusercontent.com/PaoloPana/where-is-my-mem/main/install.sh | sh
```

[`install.sh`](install.sh) picks the archive for your system from the
[releases](https://github.com/PaoloPana/where-is-my-mem/releases), checks its SHA-256,
installs the binary and prints the installed version. No account or token is needed. It
warns if the install directory is not on your `PATH`; if so, add it, e.g. in `~/.profile`:

```bash
export PATH="$HOME/.local/bin:$PATH"
```

Options go after `sh -s --`:

| Option            | Environment variable | Meaning                                         |
|-------------------|----------------------|-------------------------------------------------|
| `--version <tag>` | `WIMM_VERSION`       | Install this release instead of the latest      |
| `--dir <dir>`     | `WIMM_INSTALL_DIR`   | Install directory (default `~/.local/bin`)      |
| `--force`         |                      | Reinstall even if the same version is installed |
| `--uninstall`     |                      | Remove the binary from the install directory    |
| `-h`, `--help`    |                      | Show the options                                |

```bash
# A specific version
curl -fsSL https://raw.githubusercontent.com/PaoloPana/where-is-my-mem/main/install.sh | sh -s -- --version 0.1.0

# System-wide (sudo is used only for a directory you chose and cannot write to)
curl -fsSL https://raw.githubusercontent.com/PaoloPana/where-is-my-mem/main/install.sh | sh -s -- --dir /usr/local/bin

# Uninstall (add --dir if you installed elsewhere), or just delete the binary
curl -fsSL https://raw.githubusercontent.com/PaoloPana/where-is-my-mem/main/install.sh | sh -s -- --uninstall
```

- **Update:** run the install command again (with the same `--dir`, if you used one). It
  compares the installed `where-is-my-mem --version` with the latest release, replaces the
  binary when there is a newer one, and otherwise says it is up to date.
- **macOS:** the binaries are not signed. If Gatekeeper blocks the first run, remove the
  quarantine flag with `xattr -d com.apple.quarantine where-is-my-mem`.

### Windows

Download `where-is-my-mem-<tag>-x86_64-pc-windows-msvc.zip` from the
[latest release](https://github.com/PaoloPana/where-is-my-mem/releases/latest), extract
it and put `where-is-my-mem.exe` in a folder on your `PATH`. To update, replace the file
with the one from a newer release.

### Prebuilt archives

Every [GitHub release](https://github.com/PaoloPana/where-is-my-mem/releases) has these
archives, where `<tag>` is the release tag (e.g. `v0.1.0`):

| Platform                         | Archive                                                       |
|----------------------------------|---------------------------------------------------------------|
| Linux x86_64 (static)            | `where-is-my-mem-<tag>-x86_64-unknown-linux-musl.tar.gz`      |
| Linux aarch64 (static), Pi 3/4/5 | `where-is-my-mem-<tag>-aarch64-unknown-linux-musl.tar.gz`     |
| Linux armv7 (static), 32-bit Pi  | `where-is-my-mem-<tag>-armv7-unknown-linux-musleabihf.tar.gz` |
| macOS Intel                      | `where-is-my-mem-<tag>-x86_64-apple-darwin.tar.gz`            |
| macOS Apple silicon              | `where-is-my-mem-<tag>-aarch64-apple-darwin.tar.gz`           |
| Windows x86_64                   | `where-is-my-mem-<tag>-x86_64-pc-windows-msvc.zip`            |

Each archive holds the binary, this README and the license. The Linux binaries are
statically linked with musl and run on any distribution. `SHA256SUMS` lists the checksum
of every archive (each also has its own `.sha256` file); check a download with:

```bash
sha256sum --check --ignore-missing SHA256SUMS
```

### From source

Needs Rust 1.88 or newer ([rustup](https://rustup.rs/)). Linux, macOS and Windows are
supported.

```bash
cargo build --release      # binary in target/release/where-is-my-mem (.exe on Windows)
cargo install --path .     # or install it into ~/.cargo/bin, which rustup puts on your PATH
```

**Static Linux binary** (runs on any x86_64 distribution without dependencies; result in
`target/x86_64-unknown-linux-musl/release/`):

```bash
rustup target add x86_64-unknown-linux-musl
cargo build --release --target x86_64-unknown-linux-musl
```

**Raspberry Pi and other ARM Linux.** Cross-compile from any computer with Rust, no C
cross toolchain needed: [`.cargo/config.toml`](.cargo/config.toml) links the static musl
targets with `rust-lld`, which ships with Rust. Check the Pi with `uname -m`:

| `uname -m` | System                    | Target                           |
|------------|---------------------------|----------------------------------|
| `aarch64`  | 64-bit (e.g. Pi 4 or 5)   | `aarch64-unknown-linux-musl`     |
| `armv7l`   | 32-bit                    | `armv7-unknown-linux-musleabihf` |

```bash
rustup target add aarch64-unknown-linux-musl
cargo build --release --target aarch64-unknown-linux-musl
```

Copy `target/aarch64-unknown-linux-musl/release/where-is-my-mem` to the Pi and run it
(for 32-bit, the same with the armv7 target). Alternatively, build directly on the Pi with
`cargo build --release`.

## Usage

```bash
where-is-my-mem /path/to/analyze
```

```text
Usage: where-is-my-mem [OPTIONS] [PATH]

Arguments:
  [PATH]  Directory to analyze [default: .]

Options:
      --cross-mounts  Also descend into directories mounted from other filesystems
      --apparent      Measure apparent file sizes instead of disk usage (toggle with `a`)
      --threads <N>   Number of scanner threads [default: number of CPUs]
      --no-mouse      Leave the mouse to the terminal, e.g. to select text, instead of using it to navigate
  -h, --help          Print help
  -V, --version       Print version
```

The treemap uses 24-bit colours; most modern terminals support them.

### Keys

**Global**

| Key                    | Action                                              |
|------------------------|-----------------------------------------------------|
| `Tab` / `1` `2`        | Switch between the Disk and Docker tabs             |
| `↑` `↓` / `k` `j`      | Move the selection                                  |
| `PgUp` `PgDn`          | Move by one page                                    |
| `Home` `End` / `g` `G` | First / last entry                                  |
| `Space`                | Mark or unmark the selected entry, then move down   |
| `Esc`                  | Stop highlighting an extension, then unmark everything; with neither, quit |
| `s`                    | Open the [settings](#settings)                      |
| `?` / `F1`             | Help: every key and mouse action, for both tabs ⁰   |
| `q` `Ctrl-C`           | Quit                                                |

⁰ The keys of the tab you are in come first. `↑` `↓` `PgUp` `PgDn` `Home` `End` (or the
wheel) scroll it when it does not fit; any other key or a click closes it.

**Function keys**

The usual meanings from file managers such as Midnight Commander, as shortcuts for the
keys above and below:

| Key      | Same as   | Action                                                   |
|----------|-----------|----------------------------------------------------------|
| `F1`     | `?`       | Help                                                     |
| `F3`     | `Enter`   | Open the selected folder (Disk tab)                      |
| `F5`     | `r`       | Rescan the selected folder; in the Docker tab, refresh   |
| `F8`     | `d`       | Move to the trash or delete; in the Docker tab, remove   |
| `F9`     | `s`       | Open the settings                                        |
| `F10`    | `q`       | Quit                                                     |
| `Insert` | `Space`   | Mark or unmark the selected entry, then move down        |

Some terminals keep a few function keys for themselves (often
`F10` and `F11`); the letter keys always work.

**Disk tab**

| Key                   | Action                                                                   |
|-----------------------|--------------------------------------------------------------------------|
| `Enter` `→` / `l`     | Open the selected folder                                                 |
| `Backspace` `←` / `h` | Go to the parent folder                                                  |
| `a`                   | Toggle disk usage / apparent size                                        |
| `d` / `Delete`        | Move the marked entries, or the selected one, to the trash (or delete them, see [settings](#settings)) ¹ |
| `r`                   | Rescan the selected folder, or the current one when a file is selected ² |
| `R`                   | Rescan the current folder; in the top folder, everything ²               |
| `e`                   | Move the keys to the extensions table and back ³                         |
| `x`                   | Highlight the extension of the selected file; again, stop                |

¹ Asks for confirmation; waits until the scan or rescan is over.
² Once the first scan is over; one rescan at a time.
³ In the extensions table the navigation keys (`↑` `↓` `k` `j` `PgUp` `PgDn` `Home` `End`
`g` `G`) highlight another extension, and `Enter` or `e` go back to the folder list keeping
the highlight; other keys act as usual. Entering with nothing highlighted picks the first row.

**Docker tab**

| Key               | Action                                                                                     |
|-------------------|--------------------------------------------------------------------------------------------|
| `←` `→` / `h` `l` | Switch view: Images, Containers, Volumes, Build cache                                      |
| `d` / `Delete`    | Remove the marked entries, or the selected one (asks for confirmation; not in Build cache) |
| `p`               | In Build cache: prune the reclaimable records (asks for confirmation)                      |
| `c`               | Clean up in bulk: unused images, stopped containers, unattached volumes (a dialog)         |
| `r`               | Read everything from Docker again                                                          |

**Dialogs**

| Key                    | Confirmation                                        | Cleanup dialog                  | Settings                       |
|------------------------|-----------------------------------------------------|---------------------------------|--------------------------------|
| `Enter`                | Press the highlighted button (the action, at first) | Same                            | Same (Save, at first)          |
| `Tab`                  | Highlight the other button                          | Same                            | Same                           |
| `←` `→` `h` `l`        | Highlight the other button                          | Same                            | Change the highlighted setting |
| `y`                    | Confirm at once                                     | Run at once                     | Save at once                   |
| `n` `Esc` `q`          | Cancel at once                                      | Same                            | Same                           |
| `↑` `↓` / `k` `j`      | —                                                   | Move between the options        | Move between the settings      |
| `Space` / `1` `2` `3`  | —                                                   | Tick or untick an option        | Change a setting               |

An open dialog takes every key; other keys do nothing. So `d`, `p` or `c` followed by
`Enter` runs the action.

### Mouse

| Mouse                          | Action                                                          |
|--------------------------------|-----------------------------------------------------------------|
| Click a tab                    | Switch to it                                                    |
| Click a view in the Docker tab | Show it (names in the table's title)                            |
| Click a row                    | Select it                                                       |
| `Ctrl` + click a row           | Mark or unmark it (also in the treemap)                         |
| Wheel over a list or treemap   | Move the selection                                              |
| Click a dialog's button        | Press it; in the cleanup dialog, a click on an option ticks it  |
| **Disk tab**                   |                                                                 |
| Double click a folder          | Open it (in the list or in the treemap)                         |
| Click in the treemap           | Select the entry under the pointer                              |
| Right click in list or treemap | Go to the parent folder                                         |
| Click a folder in the path     | Go to that folder (path at the top of the screen)               |
| Click an extension             | Highlight its files; on the highlighted one, stop               |
| Wheel over the extensions      | Highlight another extension                                     |

- Rescanning has no mouse action on purpose: it may read the disk for a long time, so a
  stray click should not start it.
- While a dialog is open, clicks outside its buttons and options are ignored.
- To select text, hold `Shift` (`Option` in iTerm2) in most terminals, or start with
  `--no-mouse` to leave the mouse to the terminal entirely. Some terminals reserve
  `Ctrl` + click: use `Space` to mark there.

### Settings

`s` opens the settings dialog from either tab. Changes take effect when you press Save
(Cancel or `Esc` drops them), and are saved for the next start.

| Setting       | Values                                     | Meaning                                                                     |
|---------------|--------------------------------------------|-----------------------------------------------------------------------------|
| Size mode     | disk usage (default), apparent size        | What the disk tab measures and sorts by; `a` still toggles it for a while   |
| Delete with d | move to the trash (default), delete permanently | What `d` does in the disk tab; deleted entries cannot be restored      |
| Language      | system (default), English, Italiano        | Language of the interface; *system* follows the system's language           |

- The dialog opens with the size mode shown on screen, so after `a` a Save keeps that mode
  for the next start too. `--apparent` overrides the saved mode for one run.
- With *delete permanently*, the confirmation is titled **Delete permanently** and says
  that it cannot be undone. Folders are deleted with everything in them; links are removed,
  never followed. If a folder can only be deleted in part, the footer says so: rescan it
  (`r`) to see what is left.
- The interface is in English and Italian. With *system*, the language is taken from the
  system's preferred languages (`LC_ALL`, `LC_MESSAGES` or `LANG` on Linux, the language
  settings on macOS and Windows); a language that is not translated falls back to English.
  Numbers follow the language too: `1,5 GiB` and `1.234` in Italian.
- The settings are kept in `where-is-my-mem/config.toml` in the configuration folder:
  `$XDG_CONFIG_HOME` or `~/.config` on Linux, `~/Library/Application Support` on macOS,
  `%APPDATA%` on Windows. The dialog shows the path. It is a small TOML file:

  ```toml
  size-mode = "apparent"   # or "disk"
  delete = "trash"         # or "permanent"
  language = "system"      # or "english", "italian"
  ```

  Missing settings take their defaults. If the file cannot be read, the footer says so at
  start and the defaults are used; saving from the dialog replaces it.

### Marks

Marking works in the Disk tab and in the Images, Containers and Volumes views.

- Marked entries show a yellow `✓` (and a yellow border in the treemap); the list's frame
  says how many there are.
- With entries marked, `d` acts on all of them with one confirmation, which lists them;
  without, on the selected entry.
- Disk tab: marks stay while you move between folders, and an entry inside a marked folder
  goes with the folder.
- Docker tab: marked entries that cannot be removed are listed in the dialog as left
  alone, with the reason.
- What could not be removed stays marked.

### Disk tab

The scan runs in parallel and everything can be browsed while it runs:

- **While scanning**, the list, the extensions and the treemap appear at once and grow a
  few times per second. The list's title says `scanning, sizes so far`, the footer shows
  the progress (entries found, time, errors) instead of the summary, and a folder not
  reached yet says so. Folders still being read have a spinner instead of `▸`. When the
  scanned folder is where a filesystem is mounted (e.g. `/`, or a whole disk) and
  `--cross-mounts` is off, the footer also has a progress bar, estimated from the space in
  use on that filesystem; it stops at 99% until the scan is over. You can move, open folders, mark and switch the size mode; the
  current folder and the marks stay as the lists are re-sorted, and an entry you selected
  stays selected wherever it moves (until you pick one, the selection stays on the
  largest entry). Once the scan is
  over, sizes, order and statistics are exactly what a complete scan gives.
- **Extensions** are counted case-insensitively. Version numbers after the extension
  are skipped, so `libfoo.so.1.2` counts as `so` and `app.log.1` as `log`; a name with
  only a number after its dot (`ls.1`, `python3.12`) keeps that number.
- **Highlighting an extension** shows where its files are, as in WinDirStat: pick it with
  `e` and the arrows, with `x` on a file of that type, or with a click on its row.
  - In the treemap its files keep their colour, while every other file (and every folder
    too small to show its contents) turns dim grey, so the selection's white border and
    the marks' yellow ones stay easy to see.
  - Its row in the extensions table is drawn in its colour, and the treemap's title says
    how many of its files the current folder holds (counting the folders below), with
    their size and share of the folder.
  - It stays while you move between folders, mark, switch the size mode or rescan, and
    follows the extension when the table is re-ranked. `Esc` stops it (before unmarking),
    and so does moving the last files of that extension to the trash.
- **Moving to the trash** (`d`) waits for the scan to finish, and `d` says so: the dialog
  would show partial sizes and the scanner may still be reading the folders that would go.
  Marks made meanwhile are kept. Unless the [settings](#settings) say to delete
  permanently, the app never deletes files directly: they go to the system trash, and disk
  space is freed only when you empty it.
- **Rescanning** (`r`, `R`) shows changes made on disk after the scan (e.g. after cleaning
  up outside the app) without restarting or reading everything again:
  - the folder empties and fills again as it is read, with `rescanning, sizes so far` in
    the title and the progress in the footer, with a bar estimated from the folder's
    previous size; the folders above it and the extensions
    follow, and the rest of the tree is not read again;
  - once over, that part of the tree holds exactly what a fresh scan would find, and the
    footer says how long it took and how the folder's size changed;
  - you stay where you were: the same path, the same selected entry and the marks below it
    come back as entries arrive. What no longer exists is dropped (if your folder was
    deleted you end up in the closest one still there);
  - if the folder to rescan is gone (or is no longer a folder), the closest existing folder
    above it is rescanned instead, and the footer says so; a folder that cannot be read
    ends up empty, counted among the errors;
  - you can browse, mark and switch the size mode meanwhile; moving to the trash waits for
    the rescan to finish.

### Docker tab

The tab appears only when a `docker` executable is on the `PATH`. Everything is read the
first time the tab is opened, and again with `r`; the disk scan keeps running meanwhile.
Each view is sorted by size, with Docker's own totals (from `docker system df`) at the top
and details on the selected entry below.

| View            | Columns                                                                                         | Details add                            |
|-----------------|-------------------------------------------------------------------------------------------------|----------------------------------------|
| **Images**      | tags (`+N` when there are more), short ID, age, size, containers using it, status               |                                        |
| **Containers**  | name, image, state, what `docker ps` would say ("up 2 hours"), writable layer size, volume count | size including the image and every mount |
| **Volumes**     | name (anonymous ones shortened), driver, containers mounting it, size, status                   | mountpoint, labels (e.g. Compose project) |
| **Build cache** | the build step that produced it, type, last used and how often, size, status                    |                                        |

| View        | Status        | Meaning                                                                       |
|-------------|---------------|-------------------------------------------------------------------------------|
| Images      | `in use`      | A running container uses it                                                   |
|             | `stopped`     | Only stopped containers use it: remove them first to remove the image         |
|             | `unused`      | Tagged, no container uses it: `docker image prune -a` removes it              |
|             | `dangling`    | Untagged, no container uses it: `docker image prune` removes it               |
| Volumes     | `in use`      | A running container mounts it                                                 |
|             | `stopped`     | Only stopped containers mount it                                              |
|             | `unused`      | No container mounts it: `docker volume prune` (anonymous) or `docker volume prune --all` (named) |
| Build cache | `in use`      | Used by a running build                                                       |
|             | `shared`      | Also part of an image: pruning frees nothing while that image exists          |
|             | `reclaimable` | Can be pruned                                                                 |

**Sizes** use decimal units (MB, GB) like the Docker CLI. Images and containers are
measured exactly; volumes and build cache only by `docker system df`, which rounds them to
a few digits. Image sizes include layers shared with other images, so their sum is larger
than the total at the top, which counts them once.

#### What can be removed

| View        | Removable (`d`, or `p` for the build cache)      | Otherwise the footer says                         |
|-------------|--------------------------------------------------|---------------------------------------------------|
| Images      | `unused` and `dangling` images, with all tags    | the containers using it: remove them first        |
| Containers  | stopped ones (exited, created)                   | it is running: stop it first                      |
| Volumes     | `unused` ones, and their data                    | the containers mounting it: remove them first     |
| Build cache | all `reclaimable` records at once, with `p`      | there is nothing to prune                         |

- **Docker has no trash:** a volume's data is deleted for good. The dialog says what goes
  and what stays: an image's shared layers stay, a container's volumes stay (they then show
  up as unused in Volumes).
- **No `--force`:** if the state changed after the list was read (a container started, or
  started using the volume), Docker refuses and the reason is shown. Afterwards everything
  is read again.
- **Build cache** is pruned as a whole, like `docker builder prune`, not record by record.
  The dialog says how many records go and roughly how much space; records in use or shared
  stay, and the footer reports the space Docker reclaimed. `--all` is not used: shared
  records free nothing while their images exist and only make the next builds slower; once
  such an image is removed, its records become reclaimable and the next prune takes them.

#### Cleanup (`c`)

From any view, removes in bulk what you tick: **1.** all unused images, **2.** all
stopped containers, **3.** all volumes no container uses.

- Nothing is ticked at first. Each option shows how many entries it would remove and their
  size, updated as you tick: with the stopped containers ticked, the images and volumes
  that only those containers use count as freed too, as with `docker system prune`.
- With volumes ticked, the dialog warns that their data is deleted for good.
- It removes exactly the entries the dialog counted, one by one (containers, then images,
  then volumes), with the same commands and rules as single removals: whatever got used
  again meanwhile is refused by Docker and the rest goes on. The footer sums up what was
  removed and the first failure, if any.

## Development

How the code is organised and why: [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).

**Translations:** texts shown in the interface are written in English inside `tr!("…")`
(or `tr_key!("…")` in constants, translated where they are shown), with `{}` placeholders
in place of `format!` arguments. Each language has a catalog in `src/i18n/` that maps the
English text to its translation; a translation may reorder placeholders with `{0}`, `{1}`.
A test fails when a text has no Italian translation, when a translation is no longer used
or when its placeholders do not match, so a new text needs its Italian entry in
`src/i18n/italian.rs`. The command-line help (`--help`) stays in English.

```bash
cargo test
cargo clippy --all-targets
cargo fmt --check
```

- **CI:** pull requests and pushes to `main` run `.github/workflows/ci.yml` on Linux:
  `cargo fmt --check`, `cargo clippy --locked --all-targets -- -D warnings` and
  `cargo test --locked`.
- **Releases:** publishing a GitHub release runs `.github/workflows/release.yml`. It checks
  out the release tag, builds every platform of the [prebuilt archives](#prebuilt-archives)
  with `cargo build --locked --release` (binaries stripped) — Linux on Ubuntu (ARM
  cross-linked with `rust-lld`), macOS and Windows on GitHub's runners — packages each one
  with `.github/scripts/package.sh` and, once all have built, attaches the archives, their
  `.sha256` files and `SHA256SUMS` to the release. The tag should match the version in
  `Cargo.toml` (`v0.1.0` for `0.1.0`); the workflow warns when it does not.
- **Trying the release workflow:** publish a pre-release (e.g. `v0.1.0-rc.1`), which
  triggers it like a release; or push a tag, create a draft release for it and run
  **Actions → Release → Run workflow** with that tag (the binaries go to the draft).
  Running the workflow again replaces the files.
- **`install.sh` depends on these file names:** it finds the latest release through
  `https://github.com/PaoloPana/where-is-my-mem/releases/latest` (pre-releases and drafts
  are skipped) and downloads `where-is-my-mem-<tag>-<target>.tar.gz` and its `.sha256`
  from `releases/download/<tag>/`. To try it against another copy of the release files
  laid out the same way, set `WIMM_DOWNLOAD_BASE` (default
  `https://github.com/PaoloPana/where-is-my-mem/releases`).

## Roadmap

- [x] Move the selection to the trash, with confirmation
- [x] Docker tab: images by size and status
- [x] Docker tab: remove the selected image, with confirmation
- [x] Docker tab: containers, volumes and build cache
- [x] Docker tab: remove stopped containers and unused volumes
- [x] Docker tab: prune the build cache
- [x] Docker tab: bulk cleanup of unused images, stopped containers and unattached volumes
- [x] Mark several entries and act on them at once; confirmation buttons answered with Enter
- [x] Show the tree progressively while scanning
- [x] Rescan the selected folder
- [x] Highlight in the treemap all files of the selected extension
- [x] Mouse support: click, double click, wheel, path and tabs
- [x] Group versioned names (`libfoo.so.1.2`) under their real extension
- [x] Lower memory per node for very large disks
- [x] Progress bar while the disk scan runs (or an animation on the folders being scanned)
- [x] Settings dialog (size mode, move to the trash or delete directly, …), saved locally
- [x] Standard actions on the F1–F12 keys
- [x] Help dialog on F1 listing the actions (move, remove, …)
- [x] Interface in the system's language (English, Italian), selectable in the settings
- [ ] Docker tab as a plugin, so that more plugins can be installed later
- [ ] Trash view: empty the trash, permanently delete or restore selected files
- [ ] Other actions on the selection: open in file manager, copy path

## License

MIT, see [LICENSE](LICENSE).
