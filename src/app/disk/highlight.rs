//! Highlighting the files of one extension in the treemap, as WinDirStat
//! does when an extension is selected in its list.
//!
//! The highlight names the extension, not a row of the table: rows move
//! as the extensions are re-ranked while scanning or after a size mode
//! toggle, and an extension can leave the table for a while during a
//! rescan. The extensions table gets a cursor of its own, which is the
//! highlighted row, while it has the keyboard focus.

use std::time::{Duration, Instant};

use ratatui::layout::Position;

use super::super::Status;
use super::super::mouse::{WHEEL_STEP, row_at};
use super::Browser;
use crate::extensions::{ExtTotal, extension_of, total_below};
use crate::i18n::tr;
use crate::tree::NodeId;

/// While the tree grows, how often the highlighted extension's total in
/// the current folder is counted again: counting walks the whole folder.
const TOTAL_REFRESH: Duration = Duration::from_secs(1);

/// The highlighted extension's files below a folder, counted at `at`.
pub(super) struct CountedTotal {
    dir: NodeId,
    ext: String,
    total: ExtTotal,
    at: Instant,
    /// The folder's contents changed since it was counted.
    stale: bool,
}

impl Browser {
    /// Highlights the files of `ext` in the treemap, or nothing.
    pub(super) fn set_highlight(&mut self, ext: Option<String>) {
        if ext.is_none() {
            self.extensions_focused = false;
        }
        self.highlight = ext;
    }

    /// Clears the highlight and gives the keys back to the folder list;
    /// false if there was nothing to clear.
    pub(in crate::app) fn clear_highlight(&mut self) -> bool {
        let had = self.highlight.is_some() || self.extensions_focused;
        self.set_highlight(None);
        had
    }

    /// Row of the highlighted extension in the extensions table, if it has one.
    pub fn highlight_rank(&self) -> Option<usize> {
        self.extensions.rank_of(self.highlight.as_deref()?)
    }

    /// `e`: moves the keyboard focus between the folder list and the
    /// extensions table. Entering the table highlights its first row when
    /// nothing is highlighted yet.
    pub(super) fn toggle_extensions_focus(&mut self) {
        if self.extensions_focused {
            self.extensions_focused = false;
        } else if !self.extensions.stats().is_empty() {
            if self.highlight_rank().is_none() {
                self.highlight_row(0);
            }
            self.extensions_focused = true;
        }
    }

    /// Highlights the extension in row `index` of the table, or the closest one.
    pub(super) fn highlight_row(&mut self, index: usize) {
        let stats = self.extensions.stats();
        if let Some(stat) = stats.get(index.min(stats.len().saturating_sub(1))) {
            self.highlight = Some(stat.ext.clone());
        }
    }

    /// The navigation keys move the highlight in the extensions table.
    pub(super) fn move_highlight(&mut self, step: impl FnOnce(usize, usize) -> usize) {
        let page = self.ext_height.max(1);
        let target = match self.highlight_rank() {
            Some(rank) => step(rank, page),
            None => 0,
        };
        self.highlight_row(target);
    }

    /// `x`: highlights the extension of the selected file, or stops
    /// highlighting it if it already is.
    pub(super) fn highlight_selected_extension(&mut self) {
        let Some(id) = self.selected_id() else {
            return;
        };
        let node = self.tree.node(id);
        if node.is_dir() {
            self.status = Some(Status::Error(
                tr!("Select a file to highlight its extension").to_owned(),
            ));
            return;
        }
        let ext = extension_of(node.name);
        if self.highlight.as_deref() == Some(ext.as_str()) {
            self.set_highlight(None);
        } else {
            self.highlight = Some(ext);
        }
    }

    /// Row of the extensions table under `pos`, if any.
    fn extension_row_at(&self, pos: Position) -> Option<usize> {
        row_at(
            self.hitboxes.extensions,
            self.ext_offset,
            self.extensions.stats().len(),
            pos,
        )
    }

    /// A click on a row of the extensions table highlights it and gives it
    /// the keys; a click on the highlighted row stops highlighting. False
    /// if `pos` is not on a row.
    pub(super) fn click_extension(&mut self, pos: Position) -> bool {
        let Some(row) = self.extension_row_at(pos) else {
            return false;
        };
        if self.highlight_rank() == Some(row) {
            self.set_highlight(None);
        } else {
            self.highlight_row(row);
            self.extensions_focused = true;
        }
        true
    }

    /// The wheel over the extensions table moves the highlight; false if
    /// `pos` is not over the table.
    pub(super) fn scroll_extensions(&mut self, pos: Position, down: bool) -> bool {
        if !self.hitboxes.extensions.contains(pos) {
            return false;
        }
        self.move_highlight(|rank, _| {
            if down {
                rank.saturating_add(WHEEL_STEP)
            } else {
                rank.saturating_sub(WHEEL_STEP)
            }
        });
        true
    }

    /// Once nothing is being read, forgets a highlighted extension that no
    /// file has any more, e.g. after its last files went to the trash.
    /// While scanning it may come back, so it stays.
    pub(super) fn drop_vanished_highlight(&mut self) {
        if !self.is_scanning() && !self.is_rescanning() && self.highlight_rank().is_none() {
            self.set_highlight(None);
        }
    }

    /// Notes that the current folder's contents changed, so the treemap and
    /// the highlighted total must be redone.
    pub(super) fn forget_treemap(&mut self) {
        self.treemap = None;
        if let Some(counted) = &mut self.highlight_total {
            counted.stale = true;
        }
    }

    /// The highlighted extension's files in the current folder and below.
    ///
    /// Counting walks the whole folder, so the result is kept until the
    /// folder, the extension or the folder's contents change; while the
    /// scan or a rescan adds entries, at most once per [`TOTAL_REFRESH`].
    pub fn highlight_total(&mut self) -> Option<ExtTotal> {
        let ext = self.highlight.as_deref()?;
        let growing = self.is_scanning() || self.is_rescanning();
        let fresh = self.highlight_total.as_ref().is_some_and(|counted| {
            counted.dir == self.current
                && counted.ext == ext
                && (!counted.stale || growing && counted.at.elapsed() < TOTAL_REFRESH)
        });
        if !fresh {
            self.highlight_total = Some(CountedTotal {
                dir: self.current,
                ext: ext.to_owned(),
                total: total_below(&self.tree, self.current, ext),
                at: Instant::now(),
                stale: false,
            });
        }
        self.highlight_total.as_ref().map(|counted| counted.total)
    }
}
