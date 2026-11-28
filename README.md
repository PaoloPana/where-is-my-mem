# where-is-my-mem

A disk usage analyzer for the terminal, inspired by [WinDirStat](https://windirstat.net/).

The **Disk** tab scans a directory in parallel, then shows:

- the **folder list**, sorted by size, with share of the parent and file counts;
- the **extensions list**, with the space each file type takes and its colour;
- a **treemap** of the current folder: every file is a rectangle proportional to its size,
  coloured by extension.

When Docker is installed, the **Docker** tab lists the images by size, with what uses
each one, to see at a glance what can be cleaned up.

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

### Raspberry Pi (and other 64-bit ARM Linux)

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
| `q` `Esc` `Ctrl-C`     | Quit                                                    |
| **Disk tab**           |                                                         |
| `Enter` `→` / `l`      | Open the selected folder                                |
| `Backspace` `←` / `h`  | Go to the parent folder                                 |
| `a`                    | Toggle disk usage / apparent size                       |
| `d` / `Delete`         | Move the selection to the trash (asks for confirmation) |
| **Docker tab**         |                                                         |
| `d` / `Delete`         | Remove the selected image (asks for confirmation)       |
| `r`                    | Read the images from Docker again                       |

| Mouse                          | Action                                         |
|--------------------------------|------------------------------------------------|
| Click a tab                    | Switch to it                                   |
| Click a row                    | Select it                                      |
| Wheel over a list or treemap   | Move the selection                             |
| **Disk tab**                   |                                                |
| Double click a folder          | Open it (in the list or in the treemap)        |
| Click in the treemap           | Select the entry under the pointer             |
| Right click in list or treemap | Go to the parent folder                        |
| Click a folder in the path     | Go to that folder (path at the top of the screen) |

While the app uses the mouse, most terminals still select text with `Shift` held down
(`Option` in iTerm2). Start with `--no-mouse` to leave the mouse to the terminal entirely. Dialogs only answer to the keyboard, so a stray click never confirms one.

The treemap uses 24-bit colours; most modern terminals support them.

### Docker tab

The tab appears only when a `docker` executable is on the `PATH`. Images are read the
first time the tab is opened, and again with `r`; the disk scan keeps running meanwhile.

| Column     | Meaning                                                                 |
|------------|-------------------------------------------------------------------------|
| Image      | First tag, `+N` when there are more; `<none>` for untagged images        |
| ID         | Short image ID, as in `docker image ls`                                  |
| Created    | When the image was built                                                 |
| Size       | Size of the image, layers shared with other images included             |
| Containers | How many containers use it, and how many of them are running            |
| Status     | See below                                                                |

| Status     | Meaning                                                              |
|------------|----------------------------------------------------------------------|
| `in use`   | A running container uses it                                          |
| `stopped`  | Only stopped containers use it: remove them first to remove the image |
| `unused`   | Tagged, no container uses it: `docker image prune -a` removes it      |
| `dangling` | Untagged, no container uses it: `docker image prune` removes it       |

The panel below the table shows the selected image's tags, full ID, exact size and the
names and states of its containers. The header shows Docker's own totals from
`docker system df`, where shared layers are counted once, so they are smaller than the
sum of the Size column. Sizes use decimal units (MB, GB) like the Docker CLI, so they
can be compared with `docker image ls`.

**Removing an image** (`d`) works on `unused` and `dangling` images. For an image that
containers still use, even stopped ones, the footer names those containers instead:
remove them first, since their data would be lost. The dialog lists the tags that go
with the image; only `y` confirms. The removal never uses `--force`, so Docker itself
still refuses if a container started using the image in the meantime, and the reason is
shown. Afterwards the list is read again, as Docker's totals change.

## How it works

```text
src/
├── main.rs              CLI parsing, starts the app
├── app/
│   ├── mod.rs           app state, tabs, event loop, disk scan in the background
│   ├── disk.rs          disk tab: navigation, size modes, move to trash
│   ├── docker.rs        Docker tab: background loading, selection
│   └── mouse.rs         double clicks, rows under the pointer
├── scan.rs              parallel scanner (rayon) → recursive ScanNode tree
├── tree.rs              arena tree (Vec<Node> + NodeId), sorting, paths
├── extensions.rs        per-extension stats and colour assignment
├── treemap.rs           squarified treemap layout, pure geometry
├── docker.rs            reads images and containers through the docker CLI
├── format.rs            human-readable sizes, counts and ages
└── ui/
    ├── mod.rs           tab bar, disk tab layout, dialogs, shared helpers
    ├── treemap_view.rs  paints the treemap with half-block "pixels"
    └── docker_view.rs   Docker tab: images table and details
```

- **Scanning** runs on a background thread with a dedicated rayon pool: each folder is
  read, files are recorded and subfolders are scanned in parallel. The UI shows live
  counters meanwhile.
- **Sizes**: *disk usage* (`st_blocks × 512`, like `du`) or *apparent size* (`st_size`).
  Files with several hard links are counted once. Symlinks are never followed.
  Other filesystems (mount points) are skipped unless `--cross-mounts` is given.
- **Treemap**: the squarified algorithm lays out rectangles; each terminal cell shows two
  vertical pixels with `▀`, files get a cushion-like shading so neighbours stay distinct.
  The painted map is cached and rebuilt only when folder, size mode or window size change.
- **Move to trash** uses the system trash (freedesktop trash on Linux, Recycle Bin on
  Windows, Trash on macOS) through the [`trash`](https://crates.io/crates/trash) crate.
  Only `y` confirms; any other key cancels. The move runs on a background thread because
  across filesystems it becomes a copy. Afterwards the entry is removed from the tree and
  its size is subtracted from every parent folder and from the extension statistics,
  without rescanning. Disk space is actually freed only when the trash is emptied.
- **Mouse**: each render records where it drew the list rows, the treemap, the folders of
  the path and the tabs; clicks are matched against those areas. In the treemap, the
  cached layout tells which entry covers the clicked cell.
- **Docker** is read through the `docker` CLI rather than the Engine API, so contexts,
  rootless mode, Docker Desktop and remote hosts work as they do in the terminal.
  `docker image ls` only prints rounded sizes, so images are listed by ID and read with
  `docker image inspect`, which reports bytes; containers are inspected to learn which
  image each one uses and its state. Dangling images are requested explicitly with
  `--filter dangling=true`, because since Docker 29 `docker image ls` hides them.
  To remove an image, its tags are read again and passed to `docker image rm` (by ID
  for untagged images): removing by ID fails while an image has several tags, and
  reading them again leaves alone a tag moved to another image since the list was shown.

## Development

```bash
cargo test
```

```bash
cargo clippy --all-targets
```

## Roadmap

- [x] Move the selection to the trash, with confirmation
- [x] Docker tab: images by size and status
- [x] Docker tab: remove the selected image, with confirmation
- [ ] Docker tab: containers, volumes and build cache
- [ ] Other actions on the selection: open in file manager, copy path
- [ ] Show the tree progressively while scanning
- [ ] Rescan the selected folder
- [ ] Highlight in the treemap all files of the selected extension
- [x] Mouse support: click, double click, wheel, path and tabs
- [ ] Group versioned names (`libfoo.so.1.2`) under their real extension
- [ ] Lower memory per node for very large disks
