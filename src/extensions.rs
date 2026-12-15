//! Per-extension statistics and the colours the treemap uses for them.
//!
//! As in WinDirStat, the extensions that take the most space get distinct
//! colours; everything else is drawn in grey.

use std::collections::HashMap;
use std::ffi::OsStr;
use std::path::Path;

use ratatui::style::Color;

use crate::i18n::tr;
use crate::scan::{Entry, EntryKind};
use crate::tree::{NodeId, SizeMode, Tree};

/// Distinct colours handed out to the largest extensions, in order.
const PALETTE: [Color; 12] = [
    Color::Rgb(0x4e, 0x79, 0xe7),
    Color::Rgb(0xe1, 0x57, 0x59),
    Color::Rgb(0x59, 0xa1, 0x4f),
    Color::Rgb(0xed, 0xc9, 0x48),
    Color::Rgb(0xb0, 0x7a, 0xa1),
    Color::Rgb(0x76, 0xb7, 0xb2),
    Color::Rgb(0xf2, 0x8e, 0x2b),
    Color::Rgb(0xff, 0x9d, 0xa7),
    Color::Rgb(0x9c, 0x75, 0x5f),
    Color::Rgb(0x8c, 0xd1, 0x7d),
    Color::Rgb(0xd3, 0x72, 0xe0),
    Color::Rgb(0x49, 0xc6, 0xe5),
];

/// Colour for files whose extension is not among the largest ones.
pub const OTHER_COLOR: Color = Color::Rgb(0x9a, 0x9a, 0x9a);

#[derive(Debug, Clone)]
pub struct ExtStat {
    /// Lower-case extension without the dot; empty for files without one.
    pub ext: String,
    pub files: u64,
    pub apparent: u64,
    pub disk: u64,
}

impl ExtStat {
    pub fn size(&self, mode: SizeMode) -> u64 {
        match mode {
            SizeMode::Disk => self.disk,
            SizeMode::Apparent => self.apparent,
        }
    }

    pub fn label(&self) -> &str {
        if self.ext.is_empty() {
            tr!("(none)")
        } else {
            &self.ext
        }
    }
}

#[derive(Debug, Default)]
pub struct ExtensionTable {
    /// Sorted by size as of the last [`ExtensionTable::sort`], largest first;
    /// extensions found since then are at the end.
    stats: Vec<ExtStat>,
    /// Extension -> position in `stats`.
    rank: HashMap<String, usize>,
}

impl ExtensionTable {
    /// Adds per-extension totals, e.g. a [`tally`] of what the scan just
    /// found. The order is updated by the next [`ExtensionTable::sort`].
    pub fn merge(&mut self, stats: Vec<ExtStat>) {
        for stat in stats {
            match self.rank.get(&stat.ext) {
                Some(&index) => {
                    let total = &mut self.stats[index];
                    total.files += stat.files;
                    total.apparent += stat.apparent;
                    total.disk += stat.disk;
                }
                None => {
                    self.rank.insert(stat.ext.clone(), self.stats.len());
                    self.stats.push(stat);
                }
            }
        }
    }

    /// Adds `apparent` and `disk` bytes to the extension of the file
    /// `name`, already counted among its files: e.g. a hard-linked name
    /// that now carries the file's size.
    pub fn add_size(&mut self, name: &OsStr, apparent: u64, disk: u64) {
        self.merge(vec![ExtStat {
            ext: extension_of(name),
            files: 0,
            apparent,
            disk,
        }]);
    }

    /// Subtracts the files below `id` from the statistics, e.g. before the
    /// subtree is detached from the tree. Extensions left without files
    /// disappear; the rest is re-sorted, so colours may shift.
    pub fn remove_subtree(&mut self, tree: &Tree, id: NodeId, mode: SizeMode) {
        let files = tree
            .descendants(id)
            .map(|id| tree.node(id))
            .filter(|n| n.kind != EntryKind::Dir);
        for node in files {
            let Some(&index) = self.rank.get(&extension_of(node.name)) else {
                continue;
            };
            let stat = &mut self.stats[index];
            stat.files = stat.files.saturating_sub(1);
            stat.apparent = stat.apparent.saturating_sub(node.apparent);
            stat.disk = stat.disk.saturating_sub(node.disk);
        }
        self.stats.retain(|stat| stat.files > 0);
        self.sort(mode);
    }

    pub fn sort(&mut self, mode: SizeMode) {
        self.stats.sort_by(|a, b| {
            b.size(mode)
                .cmp(&a.size(mode))
                .then_with(|| a.ext.cmp(&b.ext))
        });
        self.rank = self
            .stats
            .iter()
            .enumerate()
            .map(|(i, stat)| (stat.ext.clone(), i))
            .collect();
    }

    pub fn stats(&self) -> &[ExtStat] {
        &self.stats
    }

    /// The extensions that get a colour of their own, in palette order.
    pub fn colored(&self) -> impl Iterator<Item = &str> {
        self.stats
            .iter()
            .take(PALETTE.len())
            .map(|s| s.ext.as_str())
    }

    /// Position of `ext` in the table, if any file has it.
    pub fn rank_of(&self, ext: &str) -> Option<usize> {
        self.rank.get(ext).copied()
    }

    pub fn color_at(&self, rank: usize) -> Color {
        PALETTE.get(rank).copied().unwrap_or(OTHER_COLOR)
    }

    /// Treemap colour for a file with this name.
    pub fn color_for(&self, file_name: &OsStr) -> Color {
        self.color_of(&extension_of(file_name))
    }

    /// Treemap colour for files with extension `ext`.
    pub fn color_of(&self, ext: &str) -> Color {
        self.rank_of(ext)
            .map_or(OTHER_COLOR, |rank| self.color_at(rank))
    }
}

/// Files of one extension below a folder, and the space they take.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ExtTotal {
    pub files: u64,
    pub apparent: u64,
    pub disk: u64,
}

impl ExtTotal {
    pub fn size(&self, mode: SizeMode) -> u64 {
        match mode {
            SizeMode::Disk => self.disk,
            SizeMode::Apparent => self.apparent,
        }
    }
}

/// The files with extension `ext` below `id`, counted as the table counts
/// them. Walks the whole subtree, but without allocating per file.
pub fn total_below(tree: &Tree, id: NodeId, ext: &str) -> ExtTotal {
    let mut total = ExtTotal::default();
    for node in tree.descendants(id).map(|id| tree.node(id)) {
        if node.kind != EntryKind::Dir && has_extension(node.name, ext) {
            total.files += 1;
            total.apparent += node.apparent;
            total.disk += node.disk;
        }
    }
    total
}

/// Whether [`extension_of`] `file_name` is `ext`, without allocating for
/// the usual ASCII extensions.
pub fn has_extension(file_name: &OsStr, ext: &str) -> bool {
    let own = real_extension(file_name).map_or(&[][..], OsStr::as_encoded_bytes);
    if own.is_ascii() {
        // `ext` comes lower-case from the table.
        own.len() == ext.len()
            && own
                .iter()
                .zip(ext.bytes())
                .all(|(&c, e)| c.to_ascii_lowercase() == e)
    } else {
        extension_of(file_name) == ext
    }
}

/// Per-extension totals of the files among `entries`, e.g. those of one
/// directory: a folder holds few extensions, so the table then merges a
/// handful of rows instead of every file.
pub fn tally(entries: &[Entry]) -> Vec<ExtStat> {
    let mut stats: Vec<ExtStat> = Vec::new();
    for entry in entries.iter().filter(|e| e.kind != EntryKind::Dir) {
        let ext = extension_of(&entry.name);
        let index = match stats.iter().position(|s| s.ext == ext) {
            Some(index) => index,
            None => {
                stats.push(ExtStat {
                    ext,
                    files: 0,
                    apparent: 0,
                    disk: 0,
                });
                stats.len() - 1
            }
        };
        let stat = &mut stats[index];
        stat.files += 1;
        stat.apparent += entry.apparent;
        stat.disk += entry.disk;
    }
    stats
}

/// Lower-case extension of a file name, empty if it has none.
/// Dot-files such as `.bashrc` have no extension, and version numbers
/// after the extension are skipped: `libfoo.so.1.2` counts as `so`.
pub fn extension_of(file_name: &OsStr) -> String {
    real_extension(file_name)
        .map(|ext| ext.to_string_lossy().to_lowercase())
        .unwrap_or_default()
}

/// The extension of `file_name` as [`Path::extension`] reads it, except
/// that trailing all-digit parts are skipped when a real extension comes
/// before them: `libfoo.so.1.2` and `app.log.1` give `so` and `log`, while
/// `notes.1`, `python3.12` or `v1.2` keep their last part, as nothing but
/// digits or a plain name comes before it.
fn real_extension(file_name: &OsStr) -> Option<&OsStr> {
    let path = Path::new(file_name);
    let last = path.extension()?;
    if !is_number(last) {
        return Some(last);
    }
    let mut stem = path.file_stem()?;
    loop {
        let rest = Path::new(stem);
        match rest.extension() {
            Some(ext) if is_number(ext) => stem = rest.file_stem()?,
            Some(ext) if !ext.is_empty() => return Some(ext),
            _ => return Some(last),
        }
    }
}

/// Whether `part` is a non-empty run of ASCII digits, e.g. a version number.
fn is_number(part: &OsStr) -> bool {
    let bytes = part.as_encoded_bytes();
    !bytes.is_empty() && bytes.iter().all(u8::is_ascii_digit)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tree::test_support::{build, dir, file};

    fn entry(name: &str, kind: EntryKind, size: u64) -> Entry {
        Entry {
            name: name.into(),
            kind,
            apparent: size,
            disk: size,
        }
    }

    /// The table of every file in `tree`, tallied by folder as in a scan.
    fn table(tree: &Tree, mode: SizeMode) -> ExtensionTable {
        let mut table = ExtensionTable::default();
        for dir in tree.descendants(tree.root()) {
            let entries: Vec<Entry> = tree
                .children(dir)
                .iter()
                .map(|&id| {
                    let node = tree.node(id);
                    Entry {
                        name: node.name.to_os_string(),
                        kind: node.kind,
                        apparent: node.apparent,
                        disk: node.disk,
                    }
                })
                .collect();
            table.merge(tally(&entries));
        }
        table.sort(mode);
        table
    }

    fn labels(table: &ExtensionTable) -> Vec<(String, u64, u64)> {
        table
            .stats()
            .iter()
            .map(|s| (s.label().to_owned(), s.files, s.disk))
            .collect()
    }

    #[test]
    fn extension_parsing() {
        assert_eq!(extension_of(OsStr::new("photo.JPG")), "jpg");
        assert_eq!(extension_of(OsStr::new("archive.tar.gz")), "gz");
        assert_eq!(extension_of(OsStr::new(".bashrc")), "");
        assert_eq!(extension_of(OsStr::new("Makefile")), "");
    }

    #[test]
    fn version_numbers_after_the_extension_are_skipped() {
        let cases = [
            ("libfoo.so.1.2", "so"),
            ("libc.so.6", "so"),
            ("libssl.SO.3.0.13", "so"),
            ("app.log.1", "log"),
            ("syslog.2.gz", "gz"),
            ("photo.2024.jpg", "jpg"),
            ("ls.1", "1"),
            ("python3.12", "12"),
            ("v1.2.3", "3"),
            ("data.0001", "0001"),
            (".so.1", "1"),
            ("odd..1", "1"),
            ("lib.so.1a", "1a"),
        ];
        for (name, ext) in cases {
            assert_eq!(extension_of(OsStr::new(name)), ext, "{name}");
        }
    }

    #[test]
    fn aggregates_and_ranks_extensions() {
        let tree = build(
            dir(
                "/x",
                vec![
                    file("a.mp4", 900, 900),
                    file("b.MP4", 100, 100),
                    file("c.txt", 50, 50),
                    file("README", 20, 20),
                ],
            ),
            SizeMode::Disk,
        );
        let table = table(&tree, SizeMode::Disk);

        assert_eq!(
            labels(&table),
            [
                ("mp4".into(), 2, 1000),
                ("txt".into(), 1, 50),
                ("(none)".into(), 1, 20)
            ]
        );
        assert_eq!(table.color_for(OsStr::new("x.mp4")), PALETTE[0]);
        assert_eq!(table.color_for(OsStr::new("unknown.zzz")), OTHER_COLOR);
        assert_eq!(table.colored().collect::<Vec<_>>(), ["mp4", "txt", ""]);
    }

    #[test]
    fn extension_matching_agrees_with_parsing() {
        let names = [
            "photo.JPG",
            "archive.tar.gz",
            ".bashrc",
            "Makefile",
            "trailing.",
            "...",
            ".hidden.txt",
            "Ünïcode.ÉTÉ",
            "kelvin.\u{212a}b",
            "a.b.c",
            "libfoo.so.1.2",
            "libÉTÉ.Été.3",
            "ls.1",
            "odd..1",
        ];
        let exts = [
            "jpg", "gz", "", "txt", "été", "kb", "c", "b.c", "JPG", "so", "1", "2",
        ];
        for name in names {
            for ext in exts {
                assert_eq!(
                    has_extension(OsStr::new(name), ext),
                    extension_of(OsStr::new(name)) == ext,
                    "{name} vs {ext}"
                );
            }
        }
    }

    #[test]
    fn totals_below_a_folder_match_the_table() {
        let tree = build(
            dir(
                "/x",
                vec![
                    dir(
                        "photos",
                        vec![file("a.jpg", 500, 512), file("b.JPG", 300, 512)],
                    ),
                    dir("jpg", vec![file("notes.txt", 10, 10)]),
                    file("c.jpg", 50, 64),
                    file("README", 20, 20),
                ],
            ),
            SizeMode::Disk,
        );
        let table = table(&tree, SizeMode::Disk);
        for stat in table.stats() {
            let total = total_below(&tree, tree.root(), &stat.ext);
            assert_eq!(
                (total.files, total.apparent, total.disk),
                (stat.files, stat.apparent, stat.disk),
                "{}",
                stat.label()
            );
        }
        let photos = tree.children(tree.root())[0];
        assert_eq!(tree.node(photos).name, OsStr::new("photos"));
        assert_eq!(
            total_below(&tree, photos, "jpg"),
            ExtTotal {
                files: 2,
                apparent: 800,
                disk: 1024
            }
        );
        assert_eq!(total_below(&tree, photos, "txt"), ExtTotal::default());
        assert_eq!(table.rank_of("jpg"), Some(0));
        assert_eq!(table.rank_of("png"), None);
        assert_eq!(table.color_of("jpg"), PALETTE[0]);
    }

    #[test]
    fn tallies_files_by_extension() {
        let stats = tally(&[
            entry("a.JPG", EntryKind::File, 10),
            entry("photos", EntryKind::Dir, 4096),
            entry("b.jpg", EntryKind::File, 5),
            entry("link", EntryKind::Other, 1),
            entry("libfoo.so.1.2", EntryKind::File, 7),
            entry("libbar.so", EntryKind::File, 3),
        ]);
        let rows: Vec<_> = stats.iter().map(|s| (s.label(), s.files, s.disk)).collect();
        assert_eq!(rows, [("jpg", 2, 15), ("(none)", 1, 1), ("so", 2, 10)]);
    }

    #[test]
    fn merged_tallies_are_ranked_by_the_next_sort() {
        let mut table = ExtensionTable::default();
        table.merge(tally(&[entry("a.txt", EntryKind::File, 10)]));
        table.sort(SizeMode::Disk);
        table.merge(tally(&[
            entry("b.txt", EntryKind::File, 10),
            entry("c.iso", EntryKind::File, 500),
        ]));
        assert_eq!(
            labels(&table),
            [("txt".into(), 2, 20), ("iso".into(), 1, 500)]
        );
        table.sort(SizeMode::Disk);
        assert_eq!(
            labels(&table),
            [("iso".into(), 1, 500), ("txt".into(), 2, 20)]
        );
        assert_eq!(table.color_for(OsStr::new("y.iso")), PALETTE[0]);
    }

    #[test]
    fn removing_a_subtree_updates_stats() {
        let tree = build(
            dir(
                "/x",
                vec![
                    dir(
                        "photos",
                        vec![file("a.jpg", 500, 500), file("b.txt", 300, 300)],
                    ),
                    file("c.txt", 350, 350),
                    file("d.jpg", 50, 50),
                ],
            ),
            SizeMode::Disk,
        );
        let mut table = table(&tree, SizeMode::Disk);
        assert_eq!(
            labels(&table),
            [("txt".into(), 2, 650), ("jpg".into(), 2, 550)]
        );

        let photos = tree.children(tree.root())[0];
        table.remove_subtree(&tree, photos, SizeMode::Disk);
        assert_eq!(
            labels(&table),
            [("txt".into(), 1, 350), ("jpg".into(), 1, 50)]
        );

        let d = *tree.children(tree.root()).last().unwrap();
        table.remove_subtree(&tree, d, SizeMode::Disk);
        assert_eq!(labels(&table), [("txt".into(), 1, 350)]);
        assert_eq!(table.color_for(OsStr::new("x.jpg")), OTHER_COLOR);
    }
}
