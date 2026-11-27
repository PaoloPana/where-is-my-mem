# where-is-my-mem

A disk usage analyzer for the terminal, inspired by [WinDirStat](https://windirstat.net/).
It scans a directory in parallel, then shows:

- the **folder list**, sorted by size, with share of the parent and file counts;
- the **extensions list**, with the space each file type takes and its colour;
- a **treemap** of the current folder: every file is a rectangle proportional to its size,
  coloured by extension.

## Usage

```bash
cargo run --release -- /path/to/analyze
```

```text
Usage: where-is-my-mem [OPTIONS] [PATH]

Arguments:
  [PATH]  Directory to analyze [default: .]

Options:
      --cross-mounts  Also descend into directories mounted from other filesystems
      --apparent      Measure apparent file sizes instead of disk usage (toggle with `a`)
      --threads <N>   Number of scanner threads [default: number of CPUs]
  -h, --help          Print help
  -V, --version       Print version
```

| Key                | Action                                 |
|--------------------|----------------------------------------|
| `↑` `↓` / `k` `j`  | Move the selection                     |
| `PgUp` `PgDn`      | Move by one page                       |
| `Home` `End` / `g` `G` | First / last entry                 |
| `Enter` `→` / `l`  | Open the selected folder               |
| `Backspace` `←` / `h` | Go to the parent folder             |
| `a`                | Toggle disk usage / apparent size      |
| `q` `Esc` `Ctrl-C` | Quit                                   |

The treemap uses 24-bit colours; most modern terminals support them.

## How it works

```text
src/
├── main.rs              CLI parsing, starts the app
├── app.rs               app state (scanning → browsing) and event loop
├── scan.rs              parallel scanner (rayon) → recursive ScanNode tree
├── tree.rs              arena tree (Vec<Node> + NodeId), sorting, paths
├── extensions.rs        per-extension stats and colour assignment
├── treemap.rs           squarified treemap layout, pure geometry
├── format.rs            human-readable sizes and counts
└── ui/
    ├── mod.rs           layout, folder list, extensions, header/footer
    └── treemap_view.rs  paints the treemap with half-block "pixels"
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

## Development

```bash
cargo test
```

```bash
cargo clippy --all-targets
```

## Roadmap

- [ ] Actions on the selection: move to trash, open in file manager, copy path
- [ ] Show the tree progressively while scanning
- [ ] Rescan the selected folder
- [ ] Highlight in the treemap all files of the selected extension
- [ ] Mouse support: click on the treemap to select
- [ ] Group versioned names (`libfoo.so.1.2`) under their real extension
- [ ] Lower memory per node for very large disks
