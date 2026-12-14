//! The names in the tree of files that have several hard links.
//!
//! A scan counts such a file once, at the first of its names it reaches;
//! the other names get size 0. When names leave the tree (moved to the
//! trash, or replaced by a rescan) this registry tells whether the size
//! went with them while the file is still linked elsewhere in the tree,
//! and which remaining name should carry it now.
//!
//! Only files that had several links when they were read are known here:
//! a scan does not record the inode of every file, which would cost memory
//! on every node for a rare case.

use std::collections::{HashMap, HashSet};

use crate::scan::{HardLink, LinkKey};
use crate::tree::NodeId;

#[derive(Debug, Default)]
pub struct HardLinks {
    files: HashMap<LinkKey, LinkedFile>,
    /// The file each known name is a link to.
    by_name: HashMap<NodeId, LinkKey>,
}

#[derive(Debug)]
struct LinkedFile {
    /// Sizes as last read at the name they are counted at.
    apparent: u64,
    disk: u64,
    /// Its names in the tree, in the order found.
    names: Vec<NodeId>,
    /// The name whose node carries the size; `None` once that name left
    /// the tree, until another one takes over.
    counted: Option<NodeId>,
}

impl HardLinks {
    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    /// Records that node `id` is the name `link` describes.
    pub fn add(&mut self, id: NodeId, link: &HardLink) {
        let file = self.files.entry(link.key).or_insert(LinkedFile {
            apparent: link.apparent,
            disk: link.disk,
            names: Vec::new(),
            counted: None,
        });
        file.names.push(id);
        if link.counted {
            file.counted = Some(id);
            file.apparent = link.apparent;
            file.disk = link.disk;
        }
        self.by_name.insert(id, link.key);
    }

    /// Forgets the names among `ids`, which left the tree. Returns the
    /// files whose size was counted at one of them: until
    /// [`HardLinks::settle`], no name carries it.
    pub fn forget(&mut self, ids: impl IntoIterator<Item = NodeId>) -> Vec<LinkKey> {
        let mut orphans = Vec::new();
        for id in ids {
            let Some(key) = self.by_name.remove(&id) else {
                continue;
            };
            let Some(file) = self.files.get_mut(&key) else {
                continue;
            };
            file.names.retain(|&name| name != id);
            if file.counted == Some(id) {
                file.counted = None;
                orphans.push(key);
            }
        }
        orphans
    }

    /// The files whose size is counted at a name for which `keep` is true.
    pub fn counted_where(&self, keep: impl Fn(NodeId) -> bool) -> HashSet<LinkKey> {
        self.files
            .iter()
            .filter(|(_, file)| file.counted.is_some_and(&keep))
            .map(|(&key, _)| key)
            .collect()
    }

    /// Gives the size of each file in `orphans` that is still without a
    /// counted name to the first of its remaining names, and forgets the
    /// files left without names. Returns the names that now carry a size,
    /// with it.
    pub fn settle(&mut self, orphans: Vec<LinkKey>) -> Vec<(NodeId, u64, u64)> {
        let mut revived = Vec::new();
        for key in orphans {
            let Some(file) = self.files.get_mut(&key) else {
                continue;
            };
            if file.counted.is_some() {
                continue;
            }
            match file.names.first() {
                Some(&name) => {
                    file.counted = Some(name);
                    revived.push((name, file.apparent, file.disk));
                }
                None => {
                    self.files.remove(&key);
                }
            }
        }
        revived
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn link(ino: u64, size: u64, counted: bool) -> HardLink {
        HardLink {
            index: 0,
            key: LinkKey { dev: 1, ino },
            apparent: size,
            disk: size,
            counted,
        }
    }

    #[test]
    fn the_size_moves_to_a_remaining_name() {
        let mut links = HardLinks::default();
        let (a, b, c) = (
            NodeId::for_tests(1),
            NodeId::for_tests(2),
            NodeId::for_tests(3),
        );
        links.add(a, &link(7, 100, true));
        links.add(b, &link(7, 100, false));
        links.add(c, &link(8, 5, true));

        // An uncounted name leaving changes nothing.
        let orphans = links.forget([b]);
        assert!(orphans.is_empty());
        assert!(links.settle(orphans).is_empty());

        links.add(b, &link(7, 100, false));
        let orphans = links.forget([a, NodeId::for_tests(9)]);
        assert_eq!(orphans, [LinkKey { dev: 1, ino: 7 }]);
        assert_eq!(links.settle(orphans), [(b, 100, 100)]);
        assert_eq!(
            links.counted_where(|id| id == b),
            HashSet::from([LinkKey { dev: 1, ino: 7 }])
        );
    }

    #[test]
    fn a_name_found_again_takes_the_size_back() {
        let mut links = HardLinks::default();
        let (a, b, again) = (
            NodeId::for_tests(1),
            NodeId::for_tests(2),
            NodeId::for_tests(3),
        );
        links.add(a, &link(7, 100, true));
        links.add(b, &link(7, 100, false));
        let orphans = links.forget([a]);
        // A rescan finds the name again before the size is given away.
        links.add(again, &link(7, 120, true));
        assert!(links.settle(orphans).is_empty());
        assert_eq!(links.counted_where(|id| id == again).len(), 1);
    }

    #[test]
    fn files_without_names_are_forgotten() {
        let mut links = HardLinks::default();
        let a = NodeId::for_tests(1);
        links.add(a, &link(7, 100, true));
        let orphans = links.forget([a]);
        assert!(links.settle(orphans).is_empty());
        assert!(links.is_empty());
    }
}
