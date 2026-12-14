# where-is-my-mem

A disk usage analyzer for the terminal, inspired by [WinDirStat](https://windirstat.net/).

The **Disk** tab scans a directory in parallel and shows, while the scan runs and after:

- the **folder list**, sorted by size, with share of the parent and file counts;
- the **extensions list**, with the space each file type takes and its colour;
- a **treemap** of the current folder: every file is a rectangle proportional to its size,
  coloured by extension. Select an extension to highlight all its files in the treemap.

When Docker is installed, the **Docker** tab lists images, containers, volumes and
build cache by size, with what uses each one, to see at a glance what can be cleaned up.

![The Disk tab: folder list, extensions and treemap of a sample directory](docs/screenshots/disk.png)

![The jpg files highlighted in the treemap, everything else dimmed](docs/screenshots/highlight.png)

![The Docker tab: images by size, with the containers that use them](docs/screenshots/docker.png)

## How to install

### Linux and macOS

Install the latest release into `~/.local/bin` with one command (Linux x86_64, aarch64
and armv7; macOS Intel and Apple silicon):

```bash
curl -fsSL https://raw.githubusercontent.com/PaoloPana/where-is-my-mem/main/install.sh | sh
```

or, with wget:

```bash
wget -qO- https://raw.githubusercontent.com/PaoloPana/where-is-my-mem/main/install.sh | sh
```

The script ([`install.sh`](install.sh)) picks the archive for your system from the
[releases](https://github.com/PaoloPana/where-is-my-mem/releases), checks its SHA-256,
installs the binary and prints the installed version. It needs no account or token, and
warns if the install directory is not on your `PATH`; if it is not, add it, e.g. in
`~/.profile`:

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

**A specific version:**

```bash
curl -fsSL https://raw.githubusercontent.com/PaoloPana/where-is-my-mem/main/install.sh | sh -s -- --version 0.1.0
```

**A custom install directory**, e.g. system-wide (the script uses `sudo` only when you
choose a directory you cannot write to):

```bash
curl -fsSL https://raw.githubusercontent.com/PaoloPana/where-is-my-mem/main/install.sh | sh -s -- --dir /usr/local/bin
```

**Update:** run the install command again (with the same `--dir`, if you used one). It
compares the installed `where-is-my-mem --version` with the latest release, replaces the
binary when there is a newer one, and otherwise says it is up to date.

**Uninstall:**

```bash
curl -fsSL https://raw.githubusercontent.com/PaoloPana/where-is-my-mem/main/install.sh | sh -s -- --uninstall
```

(add `--dir` if you installed elsewhere), or just delete the `where-is-my-mem` binary.

### Windows

Download `where-is-my-mem-<version>-x86_64-pc-windows-msvc.zip` from the
[latest release](https://github.com/PaoloPana/where-is-my-mem/releases/latest), extract
it and put `where-is-my-mem.exe` in a folder on your `PATH`. To update, replace the file
with the one from a newer release.

### From source

See [Building](#building): `cargo install --path .` from a checkout installs it into
`~/.cargo/bin`.

## Download

Every [GitHub release](https://github.com/PaoloPana/where-is-my-mem/releases) comes with
prebuilt binaries, built by the `Release` workflow (`.github/workflows/release.yml`) when
the release is published:

| Platform                         | Archive                                                         |
|----------------------------------|-----------------------------------------------------------------|
| Linux x86_64 (static)            | `where-is-my-mem-<version>-x86_64-unknown-linux-musl.tar.gz`      |
| Linux aarch64 (static), Pi 3/4/5 | `where-is-my-mem-<version>-aarch64-unknown-linux-musl.tar.gz`     |
| Linux armv7 (static), 32-bit Pi  | `where-is-my-mem-<version>-armv7-unknown-linux-musleabihf.tar.gz` |
| macOS Intel                      | `where-is-my-mem-<version>-x86_64-apple-darwin.tar.gz`            |
| macOS Apple silicon              | `where-is-my-mem-<version>-aarch64-apple-darwin.tar.gz`           |
| Windows x86_64                   | `where-is-my-mem-<version>-x86_64-pc-windows-msvc.zip`            |

Each archive holds the binary and this README. `SHA256SUMS` lists the checksum of every
archive (each one also has its own `.sha256` file); check a download with:

```bash
sha256sum --check --ignore-missing SHA256SUMS
```

The Linux binaries are statically linked with musl and run on any distribution. The macOS
binaries are not signed: if Gatekeeper blocks the first run, remove the quarantine flag with
`xattr -d com.apple.quarantine where-is-my-mem`.

## Building

You need Rust 1.88 or newer. Install it with [rustup](https://rustup.rs/), then:

```bash
cargo build --release
```

The binary is `target/release/where-is-my-mem` (`.exe` on Windows). To install it in
`~/.cargo/bin`, which rustup puts on your `PATH`:

```bash
cargo install --path .
```

Linux, macOS and Windows are supported. On Linux you can also build a fully static
binary, which runs on any x86_64 distribution without dependencies:

```bash
rustup target add x86_64-unknown-linux-musl
```

```bash
cargo build --release --target x86_64-unknown-linux-musl
```

The result is in `target/x86_64-unknown-linux-musl/release/`.

### Raspberry Pi (and other ARM Linux)

A Raspberry Pi 4 or 5 runs a 64-bit ARM kernel: check with `uname -m`, which prints
`aarch64`. The project can be cross-compiled for it from any computer with Rust, without
a C cross toolchain: `.cargo/config.toml` links the static musl target with `rust-lld`,
which ships with Rust.

```bash
rustup target add aarch64-unknown-linux-musl
```

```bash
cargo build --release --target aarch64-unknown-linux-musl
```

Copy `target/aarch64-unknown-linux-musl/release/where-is-my-mem` to the Pi and run it.
Alternatively, build directly on the Pi with the commands of the previous section.

A 32-bit system (`uname -m` prints `armv7l`) takes the `armv7-unknown-linux-musleabihf`
target instead, built the same way and also linked with `rust-lld`.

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

| Key                    | Action                                                  |
|------------------------|---------------------------------------------------------|
| `Tab` / `1` `2`        | Switch between the Disk and Docker tabs                 |
| `↑` `↓` / `k` `j`      | Move the selection                                      |
| `PgUp` `PgDn`          | Move by one page                                        |
| `Home` `End` / `g` `G` | First / last entry                                      |
| `Space`                | Mark or unmark the selected entry, then move down       |
| `Esc`                  | Stop highlighting an extension; then unmark everything; with neither, quit |
| `q` `Ctrl-C`           | Quit                                                    |
| **Disk tab**           |                                                         |
| `Enter` `→` / `l`      | Open the selected folder                                |
| `Backspace` `←` / `h`  | Go to the parent folder                                 |
| `a`                    | Toggle disk usage / apparent size                       |
| `d` / `Delete`         | Move the marked entries, or the selected one, to the trash (asks for confirmation; once the scan is over) |
| `r`                    | Rescan the selected folder, or the current one when a file is selected (once the scan is over) |
| `R`                    | Rescan the current folder; in the top folder, everything |
| `e`                    | Move the keys to the extensions table and back (highlights its first row if nothing is) |
| `x`                    | Highlight the extension of the selected file; again, stop |
| **In the extensions table** (after `e`; other keys act as usual) | |
| `↑` `↓` / `k` `j`, `PgUp` `PgDn`, `Home` `End` / `g` `G` | Highlight another extension |
| `Enter` / `e`          | Back to the folder list, keeping the highlight          |
| **Docker tab**         |                                                         |
| `←` `→` / `h` `l`      | Images, containers, volumes, build cache                |
| `d` / `Delete`         | Remove the marked images or stopped containers, or delete the marked unused volumes; with nothing marked, the selected one (asks for confirmation) |
| `p`                    | In Build cache: prune the reclaimable records (asks for confirmation) |
| `c`                    | Clean up: remove unused images, stopped containers and unattached volumes in bulk (choose in a dialog) |
| `r`                    | Read everything from Docker again                       |
| **In a confirmation**  |                                                         |
| `Enter`                | Press the highlighted button (the action, at first)     |
| `←` `→` / `Tab`        | Highlight the other button                              |
| `y` / `n` `Esc` `q`    | Confirm / cancel at once                                |

| Mouse                          | Action                                         |
|--------------------------------|------------------------------------------------|
| Click a tab                    | Switch to it                                   |
| Click a view in the Docker tab | Show it (names in the table's title)           |
| Click a row                    | Select it                                      |
| `Ctrl` + click a row           | Mark or unmark it (also in the treemap)        |
| Click a dialog's button        | Press it; in the cleanup dialog, a click on an option ticks it |
| Wheel over a list or treemap   | Move the selection                             |
| **Disk tab**                   |                                                |
| Double click a folder          | Open it (in the list or in the treemap)        |
| Click in the treemap           | Select the entry under the pointer             |
| Right click in list or treemap | Go to the parent folder                        |
| Click an extension             | Highlight its files; on the highlighted one, stop |
| Wheel over the extensions      | Highlight another extension                    |
| Click a folder in the path     | Go to that folder (path at the top of the screen) |

Rescanning has no mouse action on purpose: it reads the disk again, possibly for a long
time, so it is not something a stray click should start.

While the app uses the mouse, most terminals still select text with `Shift` held down
(`Option` in iTerm2), and some reserve `Ctrl` + click: use `Space` there to mark. Start
with `--no-mouse` to leave the mouse to the terminal entirely. While a dialog is open,
clicks outside its buttons and options are ignored.

**Marking** works in the Disk tab and in the Images, Containers and Volumes views:
marked entries show a yellow `✓` (and a yellow border in the treemap), and the list's
frame says how many there are. With entries marked, `d` acts on all of them with one
confirmation, which lists them; without, it acts on the selected entry as before. In the
Disk tab, marks stay while you move between folders, and an entry inside a marked folder
goes with the folder. In the Docker tab, marked entries that cannot be removed (an image
or volume still used by a container, a running container) are listed in the dialog as
left alone, with the reason. What could not be removed stays marked.

**Highlighting an extension** shows where its files are, as in WinDirStat: in the treemap
the files of that extension keep their colour, while every other file (and every folder too
small to show its contents) turns dim grey, so the selection's white border and the marks'
yellow ones stay easy to see. The extension's row in the table is drawn in its colour, and
the treemap's title says how many of its files the current folder holds, with their size
and share of the folder (counting the folders below). Pick it with `e` and the arrows, with
`x` on a file of that type, or with a click on its row; the highlight stays while you move
between folders, mark, toggle the size mode or rescan, and follows the extension when the
table is re-ranked. `Esc` stops it (before unmarking), and so does trashing the last files
of that extension.

**While the scan runs** everything above can already be browsed: the list, the
extensions and the treemap appear at once and grow as folders are read, a few times per second. The list's title says `scanning, sizes so far` and the
footer shows the scan's progress (entries found, time, errors) instead of its summary;
a folder the scan has not reached yet says so. You can move, open folders, mark entries
and switch the size mode with `a`. The current folder and the marks stay as the lists
are re-sorted; an entry you selected stays selected wherever it moves, otherwise the
selection stays on the largest entry. Moving to the trash waits for the scan to finish:
`d` then says so, because the dialog would show partial sizes and the scanner may still
be reading the folders that would go. Marks made meanwhile are kept for then. Once the
scan is over, sizes, order and statistics are exactly what a complete scan gives.

**Rescanning** shows changes made on disk after the scan, e.g. after cleaning up outside
the app, without restarting it and without reading everything again: `r` reads again the
selected folder (or the current one when a file is selected), `R` the current folder, so
`R` in the top folder rescans everything. The folder empties and fills again as it is
read, like during the first scan, with `rescanning, sizes so far` in the list's title and
the progress in the footer; the folders above it and the extensions follow. Once it is
over, the folder, every folder above it and the extension statistics hold exactly what a
fresh scan would find for that part of the disk, and the footer says how long it took and
how the folder's size changed. The rest of the tree is not read again.

You stay where you were: if you were in the rescanned folder, or below it, you are taken
back to the same path as its entries arrive, with the same entry selected, and marks
below it come back on the same paths. What no longer exists is dropped: a mark on a
deleted file goes, and if the folder you were in was deleted you end up in the closest
folder that is still there. If the folder you rescan is itself gone (or is no longer a
folder), the closest folder above it that still exists is rescanned instead, and the
footer says so; a folder that cannot be read ends up empty, counted among the errors, as
in a full scan. Moving to the trash waits for the rescan to finish, and only one rescan
runs at a time, after the first scan is over. You can browse, mark and switch the size
mode meanwhile.

**Confirmations** have two buttons, the action and Cancel, with the action highlighted:
the key that asked (`d`, `p`, `c`) followed by `Enter` does it. `←` `→` or `Tab` move the
highlight, `y` confirms and `n` or `Esc` cancel at once; other keys do nothing.

The treemap uses 24-bit colours; most modern terminals support them.

### Docker tab

The tab appears only when a `docker` executable is on the `PATH`. Everything is read the
first time the tab is opened, and again with `r`; the disk scan keeps running meanwhile.
The tab has four views, each sorted by size, with details on the selected entry below
and Docker's own totals for the view (from `docker system df`) at the top.

**Images**: tags (`+N` when there are more), short ID, age, size, the containers that
use the image, and its status. Sizes include layers shared with other images, so their
sum is larger than the total at the top, which counts them once.

| Status     | Meaning                                                              |
|------------|----------------------------------------------------------------------|
| `in use`   | A running container uses it                                          |
| `stopped`  | Only stopped containers use it: remove them first to remove the image |
| `unused`   | Tagged, no container uses it: `docker image prune -a` removes it      |
| `dangling` | Untagged, no container uses it: `docker image prune` removes it       |

**Containers**: name, image, state, what `docker ps` would say ("up 2 hours",
"exited (0) 3 days ago"), the size of the writable layer (the files the container added
or changed) and how many volumes it mounts. The details add the size including the image
and every mount.

**Volumes**: name (anonymous ones shortened), driver, the containers that mount it, size
and status: `in use` (a running container mounts it), `stopped` (only stopped ones do)
or `unused`. An unused anonymous volume goes with `docker volume prune`; a named one
needs `docker volume prune --all`. The details add the mountpoint and the labels, which
tell for instance which Compose project created the volume.

**Build cache**: the build step that produced each record, its type, when it was last
used and how often, size and status: `in use` (by a running build), `shared` (also part
of an image, so pruning frees nothing while that image exists) or `reclaimable`.

Sizes use decimal units (MB, GB) like the Docker CLI, so they can be compared with its
output. Images and containers are measured exactly; volumes and build cache are only
measured by `docker system df`, which rounds them to a few digits.

**Removing** (`d`) asks for confirmation first, on the marked entries if there are any.
What can go, and what the footer says instead when something cannot:

| View       | Removable                        | Otherwise                                        |
|------------|----------------------------------|--------------------------------------------------|
| Images     | `unused` and `dangling` images, with all their tags | names the containers using it: remove them first |
| Containers | stopped ones (exited, created)   | it is running: stop it first                     |
| Volumes    | `unused` ones, and their data    | names the containers mounting it: remove them first |
| Build cache | with `p`, all `reclaimable` records at once | says there is nothing to prune             |

The dialog says what goes and what stays: an image's shared layers stay, a container's
volumes stay (they then show up as unused in Volumes), and a volume's data is deleted
for good, since volumes have no trash. Nothing is removed with `--force`, so Docker
itself still refuses if the state changed after the list was read (a container started,
or started using the volume), and the reason is shown. Afterwards everything is read
again, as Docker's totals and the other lists change.

The build cache is pruned as a whole, like `docker builder prune` does, rather than one
record at a time. The dialog says how many records go and roughly how much space they
take; records in use or shared with images stay, and the footer then reports the space
Docker reclaimed. `--all` is not used: it also drops the shared records, which frees
nothing while their images exist and only makes the next builds slower. Once such an
image is removed, its records become reclaimable and the next prune takes them.

**Cleaning up** (`c`, from any view) removes in bulk what you tick in a dialog:

1. all unused images;
2. all stopped containers;
3. all volumes no container uses.

Nothing is ticked at first. Move with `↑` `↓`, tick with space, the option's number or a
click on it, run with `Enter` (or `y`, or a click on the button); `Esc`, `n` or `q` cancel. Each option shows how many entries it would
remove and their size, updated as you tick: with the stopped containers ticked, the
images and volumes that only those containers use count as freed too, as with
`docker system prune`. When volumes are ticked the dialog warns that their data is
deleted for good.

The cleanup removes exactly the entries the dialog counted, one by one, containers first,
then images, then volumes, with the same commands and the same rules as the single
removals: no `--force`, so whatever got used again meanwhile is refused by Docker and the
rest goes on. The footer then sums up what was removed and the first failure, if any.

## How it works

```text
src/
├── main.rs              CLI parsing, starts the app
├── app/
│   ├── mod.rs           app state, tabs, event loop
│   ├── scanning.rs      disk scan in the background, its listings added to the tree
│   ├── disk.rs          disk tab: navigation, size modes, move to trash, growing while scanning
│   ├── disk/rescan.rs   reading a folder again, and finding the user's place in it
│   ├── disk/highlight.rs highlighting an extension: the table's cursor, its total here
│   ├── docker.rs        Docker tab: views, background loading, removals
│   ├── cleanup.rs       the cleanup dialog and its background job
│   ├── dialog.rs        confirmation buttons: focus, keys, clicks
│   ├── list.rs          selection, marks and scrolling of a list
│   └── mouse.rs         double clicks, rows under the pointer
├── scan.rs              parallel scanner (rayon) → one listing per directory, sent as read
├── tree.rs              arena tree (Vec<Node> + NodeId), growing, sorting, paths, clearing
├── links.rs             names of files with several hard links, which one carries the size
├── extensions.rs        per-extension stats and colour assignment
├── treemap.rs           squarified treemap layout, pure geometry
├── docker.rs            runs the docker CLI, reads everything, parses its formats
├── docker/
│   ├── image.rs         images, their status, removal
│   ├── container.rs     containers, with sizes and mounts
│   ├── volume.rs        volumes and who mounts them
│   ├── build_cache.rs   build cache records
│   └── cleanup.rs       what a cleanup removes, and running it
├── format.rs            human-readable sizes, counts and ages
└── ui/
    ├── mod.rs           tab bar, disk tab layout, dialogs, shared helpers
    ├── treemap_view.rs  paints the treemap with half-block "pixels"
    ├── docker_view.rs   Docker tab: views bar, shared table and details, dialog
    └── docker_view/     one file per view, and the cleanup dialog
```

- **Scanning** runs on a background thread with a dedicated rayon pool: each folder is
  read, its entries are sent through a channel as one *listing*, and its subfolders are
  then scanned in parallel. A listing names its folder by a token and gives each
  subfolder a new one, so the UI can tell where to attach it; a folder's listing is
  always sent before its subfolders' ones. The scanner threads also tally the listing's
  files by extension, so the UI merges a few rows per folder instead of one per file.
- **Growing the tree**: the UI thread adds the listings to the arena tree a few times per
  second, for at most 30 ms at a time so that keys stay responsive (it catches up right
  after the next screen update). Nodes are only appended, so a `NodeId` names the same
  entry for the whole session: the current folder, the selection and the marks are kept
  by `NodeId`, not by position. Adding a listing adds its sizes to its folder and every
  folder above, and notes them as *grown*; only grown folders are re-sorted, which gives
  the same order as a full sort at a fraction of the cost. Building the tree while
  scanning, rather than from a separate recursive tree at the end, also lowers peak
  memory: about 250 MB instead of 430 MB for 2 million files.
- **Sizes**: *disk usage* (`st_blocks × 512`, like `du`) or *apparent size* (`st_size`).
  Files with several hard links are counted once, at the first name the scan reaches;
  the other names show 0. Symlinks are never followed. Other filesystems (mount points)
  are skipped unless `--cross-mounts` is given.
- **Rescanning** a folder keeps its node, so the `NodeId` of the folder and of everything
  above it stays valid. Its entries are detached (as after a move to the trash: they stay
  in the arena, no longer reachable from the root), their sizes come off the folder and
  every folder above, and their files come off the extension statistics; the folder's own
  size is read again. A scan of the folder then runs with the same machinery as the first
  one: its listings are added below the folder's node, a few times per second, and only
  grown folders are re-sorted. As the old nodes are gone, the current folder, the
  selection and the marks inside the folder are saved as paths relative to it and looked
  up among the new entries as they arrive; whatever is not found when the scan ends is
  dropped, and the current folder stays at the deepest part of its path that exists.
  The replaced nodes are not freed until the app exits (compacting the arena would
  change every `NodeId`), so rescanning a huge folder many times grows memory.
- **Hard links across rescans**: the scan reports every name of a file with several links
  (its device and inode), and the tree keeps, for each such file, its names and the one
  that carries its size. A rescan starts with the files counted outside the folder marked
  as already seen, so their names inside it get size 0 rather than counting them twice.
  When a name that carried the size leaves the tree (rescan or trash) and no new name in
  the folder takes it, the size goes to one of its names still in the tree, with the
  folders above and the extension statistics, so a file still linked elsewhere is not
  dropped. Totals are exact; which name shows the size may differ from a fresh scan, which
  picks whichever it reaches first anyway. One limit: only files that had several links
  when they were read are known. A file that had a single name at the scan, and got a
  second one inside the rescanned folder afterwards, is counted at both names until the
  folder holding the first name, or a folder above both, is rescanned too.
- **Treemap**: the squarified algorithm lays out rectangles; each terminal cell shows two
  vertical pixels with `▀`, files get a cushion-like shading so neighbours stay distinct.
  The painted map is cached and rebuilt only when folder, size mode, highlighted extension
  or window size change, or, while scanning, when the folder shown grew or the extension
  colours changed.
- **Highlighting** names the extension, not a row of the table, so it survives re-ranking
  (colours shift while scanning and after a size mode toggle) and a rescan that drops the
  extension for a while; it is forgotten only when, with nothing being read, no file has it
  any more. Painting a highlighted map costs the same as a plain one: each visible file's
  extension is already read to colour it. The total shown in the title walks the whole
  current folder, comparing extensions without allocating (about 40 ms for 2 million
  files), so it is kept until the folder, the extension or the folder's contents change,
  and while the scan or a rescan adds entries it is counted again at most once a second.
- **Move to trash** uses the system trash (freedesktop trash on Linux, Recycle Bin on
  Windows, Trash on macOS) through the [`trash`](https://crates.io/crates/trash) crate.
  Marked entries are moved one after the other, with a progress count. The move runs on
  a background thread because across filesystems it becomes a copy. Afterwards each
  entry moved is removed from the tree and its size is subtracted from every parent
  folder and from the extension statistics, without rescanning; a hard-linked file still
  linked elsewhere in the tree is counted there from then on. Disk space is actually freed only when the trash is emptied.
- **Mouse**: each render records where it drew the list rows, the treemap, the folders of
  the path and the tabs; clicks are matched against those areas. In the treemap, the
  cached layout tells which entry covers the clicked cell.
- **Docker** is read through the `docker` CLI rather than the Engine API, so contexts,
  rootless mode, Docker Desktop and remote hosts work as they do in the terminal.
  `docker image ls` only prints rounded sizes, so images are listed by ID and read with
  `docker image inspect`, which reports bytes; containers are inspected to learn which
  image each one uses and its state. Dangling images are requested explicitly with
  `--filter dangling=true`, because since Docker 29 `docker image ls` hides them.
  Containers are read with `docker container inspect --size`, which adds the sizes in
  bytes. Volumes and build cache come from `docker system df --verbose`, the only
  command that measures them; containers' mounts tell which ones use each volume.
  To remove an image, its tags are read again and passed to `docker image rm` (by ID
  for untagged images): removing by ID fails while an image has several tags, and
  reading them again leaves alone a tag moved to another image since the list was shown.
  Containers are removed by ID with `docker container rm`, without `--volumes`, and
  volumes by name with `docker volume rm`. The build cache is pruned with
  `docker builder prune --force`, after the app's own confirmation.

## Development

```bash
cargo test
```

```bash
cargo clippy --all-targets
```

## Releases

Publishing a GitHub release runs `.github/workflows/release.yml`: it checks out the
release tag, builds every platform of the [Download](#download) table with
`cargo build --locked --release` (binaries stripped), packages each one with
`.github/scripts/package.sh` and, once all of them have built, attaches the archives, their
`.sha256` files and `SHA256SUMS` to the release. Linux binaries are built on Ubuntu (ARM by
cross-linking with `rust-lld`), macOS and Windows binaries on GitHub's macOS and Windows
runners. The tag should match the version in `Cargo.toml` (`v0.1.0` for `0.1.0`); the
workflow warns when it does not.

To try the workflow without announcing a release, publish a pre-release (for example
`v0.1.0-rc.1`): it triggers the workflow like a release. Alternatively, push a tag, create a
draft release for it, and run **Actions → Release → Run workflow** with that tag; the
binaries are attached to the draft. Running the workflow again replaces the files.

[`install.sh`](install.sh) depends on these file names: it finds the latest release
through `https://github.com/PaoloPana/where-is-my-mem/releases/latest` (pre-releases and
drafts are skipped) and downloads `where-is-my-mem-<tag>-<target>.tar.gz` and its
`.sha256` from `releases/download/<tag>/`. To try it against another copy of the release
files laid out the same way, set `WIMM_DOWNLOAD_BASE` (default
`https://github.com/PaoloPana/where-is-my-mem/releases`).

Pull requests and pushes to `main` run `.github/workflows/ci.yml`: `cargo fmt --check`,
`cargo clippy --all-targets -- -D warnings` and `cargo test` on Linux.

## Roadmap

- [x] Move the selection to the trash, with confirmation
- [x] Docker tab: images by size and status
- [x] Docker tab: remove the selected image, with confirmation
- [x] Docker tab: containers, volumes and build cache
- [x] Docker tab: remove stopped containers and unused volumes
- [x] Docker tab: prune the build cache
- [x] Docker tab: bulk cleanup of unused images, stopped containers and unattached volumes
- [x] Mark several entries and act on them at once; confirmation buttons answered with Enter
- [ ] Other actions on the selection: open in file manager, copy path
- [x] Show the tree progressively while scanning
- [x] Rescan the selected folder
- [x] Highlight in the treemap all files of the selected extension
- [x] Mouse support: click, double click, wheel, path and tabs
- [ ] Group versioned names (`libfoo.so.1.2`) under their real extension
- [ ] Lower memory per node for very large disks

## License

MIT, see [LICENSE](LICENSE).
