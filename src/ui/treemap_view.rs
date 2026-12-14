//! Draws the treemap of the current directory.
//!
//! The map is painted on a pixel canvas twice as tall as the terminal area:
//! each cell shows two pixels with the upper half block `▀` (foreground =
//! top pixel, background = bottom pixel), which also makes pixels roughly
//! square. Files are coloured by extension and shaded like a cushion so
//! that neighbours with the same colour stay distinguishable.
//!
//! While an extension is highlighted, its files keep their colour and every
//! other file, and the folders too small to show their contents, are drawn
//! in dim grey; the selection and mark borders stay bright on top.
//!
//! Painting walks the whole visible subtree, so the result is cached and
//! only rebuilt when the directory, size mode, highlighted extension or
//! area changes (the app also drops it when what it shows changed).

use ratatui::buffer::Buffer;
use ratatui::layout::Rect as Area;
use ratatui::style::{Color, Style};

use crate::app::Browser;
use crate::extensions::{ExtensionTable, extension_of};
use crate::tree::{NodeId, SizeMode, Tree};
use crate::treemap::{Rect, squarify};

const BACKGROUND: Color = Color::Rgb(0x10, 0x10, 0x10);
/// Directories too small to show their contents.
const DIR_COLOR: Color = Color::Rgb(0x70, 0x70, 0x70);
/// Shown in the gaps between sub-pixel items of a directory.
const DIR_FILL: Color = Color::Rgb(0x30, 0x30, 0x30);
const SELECTION: Color = Color::Rgb(0xff, 0xff, 0xff);
/// Border of marked entries, like the check mark in the list.
const MARKED: Color = Color::Rgb(0xf0, 0xc8, 0x40);

/// Dimmed colours are squeezed into a narrow band of dark greys, so that
/// even the darkest highlighted colour stands out against the brightest
/// dimmed one: grey = `DIM_BASE + DIM_SCALE × luma`, ...
const DIM_BASE: f64 = 24.0;
const DIM_SCALE: f64 = 0.2;
/// ... plus this share of the colour's own hue, so the map stays readable.
const DIM_HUE: f64 = 0.12;

#[derive(Debug, Clone, PartialEq, Eq)]
struct CacheKey {
    dir: NodeId,
    mode: SizeMode,
    width: u16,
    height: u16,
    /// The highlighted extension, if any.
    highlight: Option<String>,
}

pub struct TreemapCache {
    key: CacheKey,
    canvas: Canvas,
    /// Pixel rectangle of each entry of the directory, in list order.
    entry_rects: Vec<PixelRect>,
}

/// Half-open pixel rectangle `[x0, x1) × [y0, y1)`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct PixelRect {
    x0: usize,
    y0: usize,
    x1: usize,
    y1: usize,
}

impl PixelRect {
    /// Snaps a layout rectangle to pixels. Shared edges round the same way,
    /// so neighbouring rectangles neither overlap nor leave gaps.
    fn snap(rect: &Rect, width: usize, height: usize) -> Self {
        let clamp = |v: f64, max: usize| (v.round().max(0.0) as usize).min(max);
        PixelRect {
            x0: clamp(rect.x, width),
            y0: clamp(rect.y, height),
            x1: clamp(rect.x + rect.w, width),
            y1: clamp(rect.y + rect.h, height),
        }
    }

    fn width(&self) -> usize {
        self.x1.saturating_sub(self.x0)
    }

    fn height(&self) -> usize {
        self.y1.saturating_sub(self.y0)
    }

    fn is_empty(&self) -> bool {
        self.width() == 0 || self.height() == 0
    }

    fn contains(&self, x: usize, y: usize) -> bool {
        x >= self.x0 && x < self.x1 && y >= self.y0 && y < self.y1
    }

    fn on_border(&self, x: usize, y: usize) -> bool {
        self.contains(x, y)
            && (x == self.x0 || x + 1 == self.x1 || y == self.y0 || y + 1 == self.y1)
    }
}

impl TreemapCache {
    /// Index of the entry of `dir` drawn in terminal cell (`col`, `row`) of
    /// the treemap area, if this cache shows `dir` in `mode`.
    pub fn entry_at(&self, dir: NodeId, mode: SizeMode, col: usize, row: usize) -> Option<usize> {
        if self.key.dir != dir || self.key.mode != mode {
            return None;
        }
        // A cell shows two pixels; either one counts.
        [row * 2, row * 2 + 1].into_iter().find_map(|y| {
            self.entry_rects
                .iter()
                .position(|rect| rect.contains(col, y))
        })
    }
}

struct Canvas {
    width: usize,
    height: usize,
    pixels: Vec<Color>,
}

impl Canvas {
    fn new(width: usize, height: usize) -> Self {
        Canvas {
            width,
            height,
            pixels: vec![BACKGROUND; width * height],
        }
    }

    fn get(&self, x: usize, y: usize) -> Color {
        self.pixels[y * self.width + x]
    }

    fn fill(&mut self, r: PixelRect, color: Color) {
        for y in r.y0..r.y1 {
            self.pixels[y * self.width + r.x0..y * self.width + r.x1].fill(color);
        }
    }

    /// Fills `r` with `color`, brightest in the middle and darker towards the edges.
    fn cushion(&mut self, r: PixelRect, color: Color) {
        let (w, h) = (r.width() as f64, r.height() as f64);
        for y in r.y0..r.y1 {
            let v = ((y - r.y0) as f64 + 0.5) / h;
            let fy = 4.0 * v * (1.0 - v);
            for x in r.x0..r.x1 {
                let u = ((x - r.x0) as f64 + 0.5) / w;
                let fx = 4.0 * u * (1.0 - u);
                let light = 0.5 + 0.5 * (fx * fy).sqrt();
                self.pixels[y * self.width + x] = shade(color, light);
            }
        }
    }
}

/// `color` greyed out and darkened, for what the highlight leaves out: it
/// keeps a trace of its hue so the map's structure stays readable.
fn dim(color: Color) -> Color {
    match color {
        Color::Rgb(r, g, b) => {
            let (r, g, b) = (f64::from(r), f64::from(g), f64::from(b));
            let luma = 0.299 * r + 0.587 * g + 0.114 * b;
            let grey = DIM_BASE + DIM_SCALE * luma;
            let mix = |c: f64| (grey + (c - luma) * DIM_HUE).round().clamp(0.0, 255.0) as u8;
            Color::Rgb(mix(r), mix(g), mix(b))
        }
        other => other,
    }
}

fn shade(color: Color, factor: f64) -> Color {
    match color {
        Color::Rgb(r, g, b) => {
            let scale = |c: u8| (c as f64 * factor).round().clamp(0.0, 255.0) as u8;
            Color::Rgb(scale(r), scale(g), scale(b))
        }
        other => other,
    }
}

/// Renders the treemap of `browser.current` into `area`, highlighting the
/// selected entry.
pub fn render(buf: &mut Buffer, area: Area, browser: &mut Browser) {
    if area.is_empty() {
        return;
    }
    let key = CacheKey {
        dir: browser.current,
        mode: browser.mode,
        width: area.width,
        height: area.height,
        highlight: browser.highlight.clone(),
    };
    if browser
        .treemap
        .as_ref()
        .is_none_or(|cache| cache.key != key)
    {
        browser.treemap = Some(build(&browser.tree, &browser.extensions, key));
    }
    let Some(cache) = &browser.treemap else {
        return;
    };

    let selected = cache
        .entry_rects
        .get(browser.selected)
        .copied()
        .unwrap_or_default();
    let marked: Vec<PixelRect> = browser
        .entries()
        .iter()
        .zip(&cache.entry_rects)
        .filter(|(id, _)| browser.marked.contains(id))
        .map(|(_, rect)| *rect)
        .collect();
    let pixel = |x: usize, y: usize| {
        if selected.on_border(x, y) {
            SELECTION
        } else if marked.iter().any(|rect| rect.on_border(x, y)) {
            MARKED
        } else {
            cache.canvas.get(x, y)
        }
    };

    for row in 0..area.height {
        for col in 0..area.width {
            let (x, y) = (col as usize, row as usize * 2);
            if let Some(cell) = buf.cell_mut((area.x + col, area.y + row)) {
                cell.set_char('▀')
                    .set_style(Style::new().fg(pixel(x, y)).bg(pixel(x, y + 1)));
            }
        }
    }
}

fn build(tree: &Tree, extensions: &ExtensionTable, key: CacheKey) -> TreemapCache {
    let (width, height) = (key.width as usize, key.height as usize * 2);
    let mut canvas = Canvas::new(width, height);
    let bounds = Rect::new(0.0, 0.0, width as f64, height as f64);
    let style = Painter {
        tree,
        extensions,
        mode: key.mode,
        highlight: key.highlight.as_deref(),
    };
    let entry_rects = style.paint_dir(&mut canvas, key.dir, bounds);
    TreemapCache {
        key,
        canvas,
        entry_rects,
    }
}

/// What painting a treemap needs to know besides the canvas.
struct Painter<'a> {
    tree: &'a Tree,
    extensions: &'a ExtensionTable,
    mode: SizeMode,
    highlight: Option<&'a str>,
}

impl Painter<'_> {
    /// Paints the children of `dir` inside `bounds` and returns their pixel rectangles.
    fn paint_dir(&self, canvas: &mut Canvas, dir: NodeId, bounds: Rect) -> Vec<PixelRect> {
        let tree = self.tree;
        let children = tree.children(dir);
        let sizes: Vec<u64> = children
            .iter()
            .map(|&c| tree.node(c).size(self.mode))
            .collect();
        let rects = squarify(&sizes, bounds);

        let mut pixel_rects = Vec::with_capacity(children.len());
        for (&child, rect) in children.iter().zip(&rects) {
            let px = PixelRect::snap(rect, canvas.width, canvas.height);
            pixel_rects.push(px);
            if px.is_empty() {
                continue;
            }
            let node = tree.node(child);
            if node.is_dir() && !node.children.is_empty() && px.width() >= 2 && px.height() >= 2 {
                canvas.fill(px, DIR_FILL);
                self.paint_dir(canvas, child, *rect);
            } else if node.is_dir() {
                canvas.cushion(px, self.dimmed(DIR_COLOR, false));
            } else {
                canvas.cushion(px, self.file_color(&extension_of(&node.name)));
            }
        }
        pixel_rects
    }

    /// Colour of a file with extension `ext`: its own, unless another
    /// extension is highlighted.
    fn file_color(&self, ext: &str) -> Color {
        let lit = self.highlight.is_none_or(|h| h == ext);
        self.dimmed(self.extensions.color_of(ext), lit)
    }

    /// `color`, dimmed when an extension is highlighted and this is not it.
    fn dimmed(&self, color: Color, lit: bool) -> Color {
        if self.highlight.is_some() && !lit {
            dim(color)
        } else {
            color
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapping_shares_edges() {
        let left = PixelRect::snap(&Rect::new(0.0, 0.0, 3.4, 2.0), 10, 10);
        let right = PixelRect::snap(&Rect::new(3.4, 0.0, 6.6, 2.0), 10, 10);
        assert_eq!(left.x1, right.x0);
        assert_eq!(right.x1, 10);
    }

    #[test]
    fn snapping_clamps_to_canvas() {
        let px = PixelRect::snap(&Rect::new(-1.0, 8.6, 20.0, 5.0), 10, 10);
        assert_eq!(
            px,
            PixelRect {
                x0: 0,
                y0: 9,
                x1: 10,
                y1: 10
            }
        );
    }

    #[test]
    fn entries_under_a_cell() {
        let dir = NodeId::for_tests(0);
        let cache = TreemapCache {
            key: CacheKey {
                dir,
                mode: SizeMode::Disk,
                width: 10,
                height: 2,
                highlight: None,
            },
            canvas: Canvas::new(10, 4),
            entry_rects: vec![
                PixelRect {
                    x0: 0,
                    y0: 0,
                    x1: 6,
                    y1: 4,
                },
                PixelRect {
                    x0: 6,
                    y0: 0,
                    x1: 10,
                    y1: 3,
                },
                PixelRect {
                    x0: 6,
                    y0: 3,
                    x1: 10,
                    y1: 4,
                },
            ],
        };
        assert_eq!(cache.entry_at(dir, SizeMode::Disk, 2, 1), Some(0));
        assert_eq!(cache.entry_at(dir, SizeMode::Disk, 7, 0), Some(1));
        // Cell row 1 holds pixel rows 2 and 3: the top one belongs to entry 1.
        assert_eq!(cache.entry_at(dir, SizeMode::Disk, 7, 1), Some(1));
        assert_eq!(cache.entry_at(dir, SizeMode::Disk, 10, 0), None, "outside");
        assert_eq!(
            cache.entry_at(dir, SizeMode::Apparent, 2, 1),
            None,
            "stale mode"
        );
        assert_eq!(
            cache.entry_at(NodeId::for_tests(1), SizeMode::Disk, 2, 1),
            None
        );
    }

    #[test]
    fn dimming_greys_out_and_darkens() {
        let Color::Rgb(r, g, b) = dim(Color::Rgb(0xe1, 0x57, 0x59)) else {
            panic!("not rgb");
        };
        assert!(r.max(g).max(b) < 0x60, "darker");
        // The brightest colour dimmed stays darker than the darkest of the palette.
        let Color::Rgb(w, _, _) = dim(Color::Rgb(0xff, 0xff, 0xff)) else {
            panic!("not rgb");
        };
        assert!(w < 0x50);
        assert!(r.abs_diff(g) < 0x20 && r.abs_diff(b) < 0x20, "nearly grey");
        assert!(r > g, "a trace of the hue");
    }

    /// A 20×10-pixel map of `/x` with one file per extension.
    fn painted(highlight: Option<&str>) -> (TreemapCache, ExtensionTable) {
        use crate::extensions::tally;
        use crate::scan::Entry;
        use crate::tree::test_support::{build as build_tree, dir, file};

        let tree = build_tree(
            dir(
                "/x",
                vec![
                    file("a.mp4", 600, 600),
                    file("b.txt", 300, 300),
                    dir("empty", vec![]),
                ],
            ),
            SizeMode::Disk,
        );
        let entries: Vec<Entry> = tree
            .children(tree.root())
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
        let mut extensions = ExtensionTable::default();
        extensions.merge(tally(&entries));
        extensions.sort(SizeMode::Disk);
        let key = CacheKey {
            dir: tree.root(),
            mode: SizeMode::Disk,
            width: 20,
            height: 5,
            highlight: highlight.map(str::to_owned),
        };
        (build(&tree, &extensions, key), extensions)
    }

    /// Whether two colours differ by rounding at most.
    fn close(a: Color, b: Color) -> bool {
        match (a, b) {
            (Color::Rgb(r1, g1, b1), Color::Rgb(r2, g2, b2)) => {
                r1.abs_diff(r2) <= 2 && g1.abs_diff(g2) <= 2 && b1.abs_diff(b2) <= 2
            }
            _ => a == b,
        }
    }

    /// The colour at the centre of entry `index`'s rectangle.
    fn centre(cache: &TreemapCache, index: usize) -> Color {
        let r = cache.entry_rects[index];
        cache.canvas.get((r.x0 + r.x1) / 2, (r.y0 + r.y1) / 2)
    }

    #[test]
    fn highlighting_dims_the_other_extensions() {
        let (plain, extensions) = painted(None);
        let (lit, _) = painted(Some("txt"));
        assert_eq!(lit.entry_rects, plain.entry_rects, "same layout");
        assert_eq!(centre(&lit, 1), centre(&plain, 1), "txt keeps its colour");
        assert!(
            close(centre(&plain, 0), extensions.color_of("mp4")),
            "brightest at the centre"
        );
        assert!(close(centre(&lit, 0), dim(extensions.color_of("mp4"))));
        assert_ne!(centre(&lit, 2), centre(&plain, 2), "folders are dimmed too");

        let (none, _) = painted(Some("iso"));
        assert!(close(centre(&none, 1), dim(extensions.color_of("txt"))));
    }

    #[test]
    fn border_detection() {
        let r = PixelRect {
            x0: 1,
            y0: 1,
            x1: 4,
            y1: 4,
        };
        assert!(r.on_border(1, 2));
        assert!(r.on_border(3, 3));
        assert!(!r.on_border(2, 2));
        assert!(!r.on_border(0, 0));
        assert!(!r.on_border(4, 2));
    }
}
