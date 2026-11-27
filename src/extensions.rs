//! Per-extension statistics and the colours the treemap uses for them.
//!
//! As in WinDirStat, the extensions that take the most space get distinct
//! colours; everything else is drawn in grey.

use std::collections::HashMap;
use std::ffi::OsStr;
use std::path::Path;

use ratatui::style::Color;

use crate::scan::EntryKind;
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
            "(none)"
        } else {
            &self.ext
        }
    }
}

#[derive(Debug)]
pub struct ExtensionTable {
    /// Sorted by size in the current mode, largest first.
    stats: Vec<ExtStat>,
    /// Extension -> position in `stats`.
    rank: HashMap<String, usize>,
}

impl ExtensionTable {
    pub fn build(tree: &Tree, mode: SizeMode) -> Self {
        let mut by_ext: HashMap<String, ExtStat> = HashMap::new();
        let files = tree
            .descendants(tree.root())
            .map(|id| tree.node(id))
            .filter(|n| n.kind != EntryKind::Dir);
        for node in files {
            let ext = extension_of(&node.name);
            let stat = by_ext.entry(ext.clone()).or_insert_with(|| ExtStat {
                ext,
                files: 0,
                apparent: 0,
                disk: 0,
            });
            stat.files += 1;
            stat.apparent += node.apparent;
            stat.disk += node.disk;
        }
        let mut table = ExtensionTable {
            stats: by_ext.into_values().collect(),
            rank: HashMap::new(),
        };
        table.sort(mode);
        table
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
            let Some(&index) = self.rank.get(&extension_of(&node.name)) else {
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

    pub fn color_at(&self, rank: usize) -> Color {
        PALETTE.get(rank).copied().unwrap_or(OTHER_COLOR)
    }

    /// Treemap colour for a file with this name.
    pub fn color_for(&self, file_name: &OsStr) -> Color {
        self.rank
            .get(&extension_of(file_name))
            .map_or(OTHER_COLOR, |&rank| self.color_at(rank))
    }
}

/// Lower-case extension of a file name, empty if it has none.
/// Dot-files such as `.bashrc` have no extension.
pub fn extension_of(file_name: &OsStr) -> String {
    Path::new(file_name)
        .extension()
        .map(|ext| ext.to_string_lossy().to_lowercase())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scan::ScanNode;
    use std::path::PathBuf;

    fn file(name: &str, size: u64) -> ScanNode {
        ScanNode {
            name: name.into(),
            kind: EntryKind::File,
            apparent: size,
            disk: size,
            files: 1,
            children: vec![],
        }
    }

    #[test]
    fn extension_parsing() {
        assert_eq!(extension_of(OsStr::new("photo.JPG")), "jpg");
        assert_eq!(extension_of(OsStr::new("archive.tar.gz")), "gz");
        assert_eq!(extension_of(OsStr::new(".bashrc")), "");
        assert_eq!(extension_of(OsStr::new("Makefile")), "");
    }

    #[test]
    fn aggregates_and_ranks_extensions() {
        let children = vec![
            file("a.mp4", 900),
            file("b.MP4", 100),
            file("c.txt", 50),
            file("README", 20),
        ];
        let root = ScanNode {
            name: "/x".into(),
            kind: EntryKind::Dir,
            apparent: 1070,
            disk: 1070,
            files: 4,
            children,
        };
        let tree = Tree::from_scan(root, PathBuf::from("/x"), SizeMode::Disk);
        let table = ExtensionTable::build(&tree, SizeMode::Disk);

        let exts: Vec<_> = table
            .stats()
            .iter()
            .map(|s| (s.label(), s.files, s.disk))
            .collect();
        assert_eq!(exts, [("mp4", 2, 1000), ("txt", 1, 50), ("(none)", 1, 20)]);
        assert_eq!(table.color_for(OsStr::new("x.mp4")), PALETTE[0]);
        assert_eq!(table.color_for(OsStr::new("unknown.zzz")), OTHER_COLOR);
    }

    #[test]
    fn removing_a_subtree_updates_stats() {
        let photos = ScanNode {
            name: "photos".into(),
            kind: EntryKind::Dir,
            apparent: 800,
            disk: 800,
            files: 2,
            children: vec![file("a.jpg", 500), file("b.txt", 300)],
        };
        let root = ScanNode {
            name: "/x".into(),
            kind: EntryKind::Dir,
            apparent: 1200,
            disk: 1200,
            files: 4,
            children: vec![photos, file("c.txt", 350), file("d.jpg", 50)],
        };
        let tree = Tree::from_scan(root, PathBuf::from("/x"), SizeMode::Disk);
        let mut table = ExtensionTable::build(&tree, SizeMode::Disk);
        let labels = |t: &ExtensionTable| -> Vec<(String, u64, u64)> {
            t.stats()
                .iter()
                .map(|s| (s.label().to_owned(), s.files, s.disk))
                .collect()
        };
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
