# How where-is-my-mem works

Design notes for contributors. For installing and using the app, see the
[README](../README.md).

## Source layout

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
│   ├── settings.rs      the settings dialog: rows, values, keys, clicks
│   ├── dialog.rs        confirmation buttons: focus, keys, clicks
│   ├── keys.rs          function keys, as shortcuts for the tabs' own keys
│   ├── help.rs          the help: its sections of keys, scrolling
│   ├── list.rs          selection, marks and scrolling of a list
│   └── mouse.rs         double clicks, rows under the pointer
├── scan.rs              parallel scanner (rayon) → one listing per directory, sent as read
├── tree.rs              arena tree (40-byte nodes + NodeId), growing, sorting, paths, clearing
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
├── settings.rs          the settings and their TOML file
├── format.rs            human-readable sizes, counts and ages, in the language in use
├── i18n/                tr! and tr_key!, the language in use, the system's language
│   └── italian.rs       Italian catalog: English text → Italian text
└── ui/
    ├── mod.rs           tab bar, disk tab layout, dialogs, shared helpers
    ├── treemap_view.rs  paints the treemap with half-block "pixels"
    ├── settings_view.rs the settings dialog, over either tab
    ├── help_view.rs     the help dialog, scrolled to fit
    ├── docker_view.rs   Docker tab: views bar, shared table and details, dialog
    └── docker_view/     one file per view, and the cleanup dialog
```

## Disk tab

### Scanning

- The scan runs on a background thread with a dedicated rayon pool. Each folder is read,
  its entries are sent through a channel as one *listing*, and its subfolders are then
  scanned in parallel.
- A listing names its folder by a token and gives each subfolder a new one, so the UI can
  tell where to attach it. A folder's listing is always sent before its subfolders' ones,
  and every folder gets one, even when empty or unreadable.
- The scanner threads also tally each listing's files by extension, so the UI merges a few
  rows per folder instead of one per file.

### Growing the tree

- The UI thread adds the listings to the arena tree a few times per second, for at most
  30 ms at a time so that keys stay responsive; it catches up right after the next screen
  update.
- Nodes are only appended, so a `NodeId` names the same entry for the whole session. The
  current folder, the selection and the marks are kept by `NodeId`, not by position.
- Adding a listing adds its sizes to its folder and every folder above, and notes them as
  *grown*. Only grown folders are re-sorted, which gives the same order as a full sort at
  a fraction of the cost.
- While adding listings, the UI keeps, for each folder still being read, how many folders
  at or below it still wait for their listing (counting the folders above a rescanned
  one). Only folders being read are counted, not the whole tree, so nodes stay as small;
  a folder with a count spins in the list instead of showing `▸`.
- The footer's progress bar compares what was found on disk so far with an estimate made
  before the scan: the space in use on the filesystem (`statvfs`) when the root is where
  that filesystem is mounted and mounts are not crossed, or the folder's previous size for
  a rescan. Without an estimate (any other folder) there is no bar. The bar stops at 99%
  until the scan is over, as compression, snapshots or unreadable folders make the
  estimate a little off.
- Building the tree while scanning, rather than from a separate recursive tree at the end,
  also lowers peak memory: about 250 MB instead of 430 MB for 2 million files (before the
  smaller nodes below).

### Memory per node

- A node takes 40 bytes and allocates nothing of its own: sizes, where its name starts
  and how long it is, its parent and, for a folder, an index in a separate folder table.
- Names are packed one after the other in a single byte buffer instead of one heap
  allocation each, which saved the allocator's per-block overhead on every entry.
- Only folders, a small part of the entries, have a list of children and a file count, in
  the folder table; any other entry counts as 1 file with no children.
- `Tree::node` returns a small view (`Node`) built from these parts, so callers read
  `name`, `parent`, `children` and the sizes as before.
- A synthetic tree of 2 million entries (one folder for every 10 files) peaks at about
  140 MB instead of 260 MB.

### Sizes

- Two modes: *disk usage* (`st_blocks × 512`, like `du`) or *apparent size* (`st_size`).
- Files with several hard links are counted once, at the first name the scan reaches; the
  other names show 0.
- Symlinks are never followed. Other filesystems (mount points) are skipped unless
  `--cross-mounts` is given.

### Rescanning

- A rescan keeps the folder's node, so the `NodeId` of the folder and of everything above
  it stays valid.
- Its entries are detached (as after a move to the trash: they stay in the arena, no
  longer reachable from the root), their sizes come off the folder and every folder above,
  and their files come off the extension statistics. The folder's own size is read again.
- A scan of the folder then runs with the same machinery as the first one: its listings
  are added below the folder's node, a few times per second, and only grown folders are
  re-sorted.
- As the old nodes are gone, the current folder, the selection and the marks inside the
  folder are saved as paths relative to it and looked up among the new entries as they
  arrive. Whatever is not found when the scan ends is dropped, and the current folder
  stays at the deepest part of its path that exists.
- The replaced nodes are not freed until the app exits (compacting the arena would change
  every `NodeId`), so rescanning a huge folder many times grows memory.

### Hard links across rescans

- The scan reports every name of a file with several links (its device and inode), and
  the tree keeps, for each such file, its names and the one that carries its size.
- A rescan starts with the files counted outside the folder marked as already seen, so
  their names inside it get size 0 rather than counting them twice.
- When a name that carried the size leaves the tree (rescan or trash) and no new name in
  the folder takes it, the size goes to one of its names still in the tree, together with
  the folders above and the extension statistics, so a file still linked elsewhere is not
  dropped.
- Totals are exact; which name shows the size may differ from a fresh scan, which picks
  whichever it reaches first anyway.
- One limit: only files that had several links when they were read are known. A file that
  had a single name at the scan, and got a second one inside the rescanned folder
  afterwards, is counted at both names until the folder holding the first name, or a
  folder above both, is rescanned too.

### Treemap

- The squarified algorithm lays out the rectangles. Each terminal cell shows two vertical
  pixels with `▀`; files get a cushion-like shading so neighbours stay distinct.
- The painted map is cached and rebuilt only when the folder, the size mode, the
  highlighted extension or the window size change, or, while scanning, when the folder
  shown grew or the extension colours changed.

### Highlighting an extension

- The highlight names the extension, not a row of the table, so it survives re-ranking
  (colours shift while scanning and after a size mode toggle) and a rescan that drops the
  extension for a while. It is forgotten only when, with nothing being read, no file has
  it any more.
- Dimmed colours are squeezed into a narrow band of dark greys with a trace of their hue,
  so even the darkest palette colour stands out against the brightest dimmed one.
- Painting a highlighted map costs the same as a plain one: each visible file's extension
  is already read to colour it.
- The total in the treemap's title walks the whole current folder, comparing extensions
  without allocating (about 40 ms for 2 million files). It is kept until the folder, the
  extension or the folder's contents change, and while the scan or a rescan adds entries
  it is counted again at most once a second.

### Move to trash

- Uses the system trash (freedesktop trash on Linux, Recycle Bin on Windows, Trash on
  macOS) through the [`trash`](https://crates.io/crates/trash) crate.
- Marked entries are moved one after the other, with a progress count. The move runs on a
  background thread because across filesystems it becomes a copy.
- Afterwards each entry moved is removed from the tree and its size is subtracted from
  every parent folder and from the extension statistics, without rescanning. A
  hard-linked file still linked elsewhere in the tree is counted there from then on.
- Disk space is actually freed only when the trash is emptied.

### Deleting permanently

- With the *delete permanently* setting, the same job runs `remove_dir_all` or
  `remove_file` instead of the trash, on `symlink_metadata` so links are removed rather
  than followed. The tree is updated the same way afterwards.
- A folder that fails half way may be partly gone while the tree still counts all of it;
  the error says to rescan it rather than guessing what is left.

## Settings

- `Settings` is a plain struct with serde defaults, saved as TOML with kebab-case keys.
  Missing keys take their defaults and unknown ones are ignored, so files from other
  versions keep loading.
- The file is written to a temporary name and renamed over the old one, so a failed write
  never leaves a truncated file.
- The dialog edits a copy and the app applies it only on Save. It belongs to the app, not
  to a tab, and takes every key and click while open, before the tabs' own dialogs.
- Saved settings take effect even when the file cannot be written; the footer says why
  they were not saved.

## Translations

- English is written in the code and is the key of every catalog, gettext-style:
  `tr!("Delete")` returns the text in the language in use, and `tr!("Saved to {}", path)`
  also fills `{}` placeholders (a translation can reorder them with `{0}`, `{1}`). Whole
  sentences are translated, never assembled from translated words, so each language can
  keep its own word order; plurals go through `plural(n, one, many)`.
- The language is a global set at start from the settings (or `sys-locale` for *system*)
  and again on Save, so text is translated when it is drawn and a change shows at once.
  Tests keep it per thread, so one test can switch to Italian without affecting others.
- A test reads the sources for every `tr!`, `tr_key!` and `plural` literal and fails when
  one has no Italian entry, when an entry is unused or when placeholders differ.

## Mouse

- Each render records where it drew the list rows, the treemap, the folders of the path
  and the tabs; clicks are matched against those areas.
- In the treemap, the cached layout tells which entry covers the clicked cell.

## Docker tab

### Reading

- Docker is read through the `docker` CLI rather than the Engine API, so contexts,
  rootless mode, Docker Desktop and remote hosts work as they do in the terminal.
- `docker image ls` only prints rounded sizes, so images are listed by ID and read with
  `docker image inspect`, which reports bytes. Containers are inspected to learn which
  image each one uses and its state.
- Dangling images are requested explicitly with `--filter dangling=true`, because since
  Docker 29 `docker image ls` hides them.
- Containers are read with `docker container inspect --size`, which adds the sizes in
  bytes.
- Volumes and build cache come from `docker system df --verbose`, the only command that
  measures them; containers' mounts tell which ones use each volume.

### Removing

- To remove an image, its tags are read again and passed to `docker image rm` (by ID for
  untagged images): removing by ID fails while an image has several tags, and reading them
  again leaves alone a tag moved to another image since the list was shown.
- Containers are removed by ID with `docker container rm`, without `--volumes`; volumes by
  name with `docker volume rm`.
- The build cache is pruned with `docker builder prune --force`, after the app's own
  confirmation. `--all` is not used: it also drops the records shared with images, which
  frees nothing while those images exist and only makes the next builds slower.
- Nothing else is removed with `--force`, so Docker itself still refuses if the state
  changed after the list was read, and the reason is shown.
