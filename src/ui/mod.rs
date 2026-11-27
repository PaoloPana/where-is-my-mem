//! Screen layout and widgets.
//!
//! ```text
//! ┌ header: current path, total size, size mode ─────────────────┐
//! │ directory list               │ extensions                    │
//! ├──────────────────────────────┴───────────────────────────────┤
//! │ treemap                                                      │
//! └ footer: key bindings, scan summary ──────────────────────────┘
//! ```

pub mod treemap_view;

use std::sync::atomic::Ordering;

use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Cell, Paragraph, Row, Table, TableState};

use crate::app::{App, Browser, Phase, ScanJob};
use crate::extensions::OTHER_COLOR;
use crate::format::{human_count, human_size, percent};
use crate::scan::EntryKind;

const SPINNER: [char; 10] = ['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'];

pub fn render(frame: &mut Frame, app: &mut App) {
    match &mut app.phase {
        Phase::Scanning(job) => render_scanning(frame, job),
        Phase::Browsing(browser) => render_browser(frame, browser),
    }
}

fn render_scanning(frame: &mut Frame, job: &ScanJob) {
    let elapsed = job.started.elapsed();
    let spinner = SPINNER[(elapsed.as_millis() / 100) as usize % SPINNER.len()];
    let progress = &job.progress;
    let stat = |label: &str, value: String| {
        Line::from(vec![
            Span::raw(format!("{label:>8}  ")).dim(),
            Span::raw(value).bold(),
        ])
    };
    let lines = vec![
        Line::from(format!("{spinner} Scanning {}", job.root.display())).bold(),
        Line::default(),
        stat("files", human_count(progress.files.load(Ordering::Relaxed))),
        stat(
            "folders",
            human_count(progress.dirs.load(Ordering::Relaxed)),
        ),
        stat("size", human_size(progress.bytes.load(Ordering::Relaxed))),
        stat(
            "errors",
            human_count(progress.errors.load(Ordering::Relaxed)),
        ),
        stat("elapsed", format!("{:.1}s", elapsed.as_secs_f64())),
        Line::default(),
        Line::from("q to quit").dim(),
    ];

    let height = lines.len() as u16 + 2;
    let [_, area, _] = Layout::vertical([
        Constraint::Fill(1),
        Constraint::Length(height),
        Constraint::Fill(1),
    ])
    .areas(frame.area());
    let [_, area, _] = Layout::horizontal([
        Constraint::Fill(1),
        Constraint::Max(72),
        Constraint::Fill(1),
    ])
    .areas(area);
    let block = Block::bordered().title(" where-is-my-mem ");
    frame.render_widget(Paragraph::new(lines).block(block), area);
}

fn render_browser(frame: &mut Frame, browser: &mut Browser) {
    let [header, top, map, footer] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Percentage(45),
        Constraint::Min(4),
        Constraint::Length(1),
    ])
    .areas(frame.area());
    let [list, extensions] =
        Layout::horizontal([Constraint::Percentage(62), Constraint::Percentage(38)]).areas(top);

    render_header(frame, header, browser);
    render_entries(frame, list, browser);
    render_extensions(frame, extensions, browser);
    render_treemap(frame, map, browser);
    render_footer(frame, footer, browser);
}

fn render_header(frame: &mut Frame, area: Rect, browser: &Browser) {
    let node = browser.tree.node(browser.current);
    let line = Line::from(vec![
        Span::raw(" where-is-my-mem ").reversed().bold(),
        Span::raw(format!(
            " {} ",
            browser.tree.path(browser.current).display()
        ))
        .bold(),
        Span::raw(format!(
            "· {} · {} files · {}",
            human_size(node.size(browser.mode)),
            human_count(node.files),
            browser.mode.label(),
        ))
        .dim(),
    ]);
    frame.render_widget(line, area);
}

fn render_entries(frame: &mut Frame, area: Rect, browser: &mut Browser) {
    let total = browser.tree.node(browser.current).size(browser.mode);
    let count = browser.entries().len();
    let block = Block::bordered().title(" Folder ").title_bottom(
        Line::from(format!(" {}/{} ", (browser.selected + 1).min(count), count)).right_aligned(),
    );

    // Only build rows for the visible window: directories can hold millions of entries.
    let height = block.inner(area).height.saturating_sub(1) as usize;
    browser.list_height = height;
    if browser.selected < browser.list_offset {
        browser.list_offset = browser.selected;
    } else if browser.selected >= browser.list_offset + height {
        browser.list_offset = browser.selected + 1 - height;
    }
    let visible = browser
        .entries()
        .iter()
        .skip(browser.list_offset)
        .take(height);

    let rows = visible.map(|&id| {
        let node = browser.tree.node(id);
        let size = node.size(browser.mode);
        let name = node.name.to_string_lossy();
        let (marker, label) = match node.kind {
            EntryKind::Dir => (Span::raw("▸ ").bold(), Span::raw(format!("{name}/")).bold()),
            EntryKind::File => (
                Span::styled(
                    "■ ",
                    Style::new().fg(browser.extensions.color_for(&node.name)),
                ),
                Span::raw(name),
            ),
            EntryKind::Other => (
                Span::styled("■ ", Style::new().fg(OTHER_COLOR)),
                Span::raw(name).italic(),
            ),
        };
        let share = percent(size, total);
        Row::new(vec![
            Cell::from(Line::from(vec![marker, label])),
            Cell::from(Line::from(human_size(size)).right_aligned()),
            Cell::from(format!("{} {share:5.1}%", bar(share / 100.0, 10))),
            Cell::from(Line::from(human_count(node.files)).right_aligned()),
        ])
    });

    let header = Row::new(vec![
        Cell::from("Name"),
        Cell::from(Line::from("Size").right_aligned()),
        Cell::from("Share"),
        Cell::from(Line::from("Files").right_aligned()),
    ])
    .bold()
    .underlined();
    let table = Table::new(
        rows,
        [
            Constraint::Fill(1),
            Constraint::Length(10),
            Constraint::Length(17),
            Constraint::Length(10),
        ],
    )
    .header(header)
    .block(block)
    .row_highlight_style(Style::new().add_modifier(Modifier::REVERSED));

    let mut state = TableState::default();
    if count > 0 {
        state.select(Some(browser.selected - browser.list_offset));
    }
    frame.render_stateful_widget(table, area, &mut state);
}

fn render_extensions(frame: &mut Frame, area: Rect, browser: &Browser) {
    let root_total = browser.tree.node(browser.tree.root()).size(browser.mode);
    let block = Block::bordered().title(" Extensions ");
    let height = block.inner(area).height.saturating_sub(1) as usize;

    let rows = browser
        .extensions
        .stats()
        .iter()
        .take(height)
        .enumerate()
        .map(|(rank, stat)| {
            let size = stat.size(browser.mode);
            Row::new(vec![
                Cell::from(Span::styled(
                    "██",
                    Style::new().fg(browser.extensions.color_at(rank)),
                )),
                Cell::from(stat.label().to_owned()),
                Cell::from(Line::from(human_size(size)).right_aligned()),
                Cell::from(
                    Line::from(format!("{:.1}%", percent(size, root_total))).right_aligned(),
                ),
                Cell::from(Line::from(human_count(stat.files)).right_aligned()),
            ])
        });
    let header = Row::new(vec![
        Cell::from(""),
        Cell::from("Ext"),
        Cell::from(Line::from("Size").right_aligned()),
        Cell::from(Line::from("Share").right_aligned()),
        Cell::from(Line::from("Files").right_aligned()),
    ])
    .bold()
    .underlined();
    let table = Table::new(
        rows,
        [
            Constraint::Length(2),
            Constraint::Fill(1),
            Constraint::Length(10),
            Constraint::Length(6),
            Constraint::Length(9),
        ],
    )
    .header(header)
    .block(block);
    frame.render_widget(table, area);
}

fn render_treemap(frame: &mut Frame, area: Rect, browser: &mut Browser) {
    let title = match browser.selected_id() {
        Some(id) => format!(" Treemap · {} ", browser.tree.path(id).display()),
        None => " Treemap ".to_owned(),
    };
    let block = Block::new().borders(Borders::TOP).title(title);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    treemap_view::render(frame.buffer_mut(), inner, browser);
}

fn render_footer(frame: &mut Frame, area: Rect, browser: &Browser) {
    let keys = [
        ("↑↓", "move"),
        ("⏎/→", "open"),
        ("⌫/←", "up"),
        ("a", "size mode"),
        ("q", "quit"),
    ];
    let mut spans = Vec::new();
    for (key, action) in keys {
        spans.push(Span::raw(format!(" {key} ")).reversed());
        spans.push(Span::raw(format!(" {action}  ")));
    }
    let summary = format!(
        "{} entries scanned in {:.1}s · {} errors ",
        human_count(browser.tree.len() as u64),
        browser.scan_time.as_secs_f64(),
        human_count(browser.scan_errors),
    );
    let [left, right] = Layout::horizontal([
        Constraint::Fill(1),
        Constraint::Length(summary.chars().count() as u16),
    ])
    .areas(area);
    frame.render_widget(Line::from(spans), left);
    frame.render_widget(
        Paragraph::new(summary).dim().alignment(Alignment::Right),
        right,
    );
}

/// A horizontal bar `width` cells wide, filled to `fraction` with 1/8-cell precision.
fn bar(fraction: f64, width: usize) -> String {
    const PARTIAL: [char; 8] = [' ', '▏', '▎', '▍', '▌', '▋', '▊', '▉'];
    let eighths = (fraction.clamp(0.0, 1.0) * (width * 8) as f64).round() as usize;
    let (full, rest) = (eighths / 8, eighths % 8);
    let mut out = "█".repeat(full);
    if full < width {
        out.push(PARTIAL[rest]);
        out.extend(std::iter::repeat_n(' ', width - full - 1));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::bar;

    #[test]
    fn bars() {
        assert_eq!(bar(0.0, 4), "    ");
        assert_eq!(bar(1.0, 4), "████");
        assert_eq!(bar(0.5, 4), "██  ");
        assert_eq!(bar(0.5 + 1.0 / 32.0, 4), "██▏ ");
        assert_eq!(bar(2.0, 4), "████");
    }
}
