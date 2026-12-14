//! The Docker tab: images, containers, volumes or build cache by size,
//! with details on the selected entry.
//!
//! ```text
//! ┌ tabs │ count, Docker's own totals for the view ──────────────┐
//! ┌ Images 9 │ Containers 5 │ Volumes 3 │ Build cache 5 ──────────┐
//! │ table of the current view                                    │
//! ├──────────────────────────────────────────────────────────────┤
//! │ details of the selected entry                                │
//! └ footer: key bindings or status ──────────────────────────────┘
//! ```
//!
//! The view names in the table's title can be clicked. The image removal
//! confirmation is drawn on top.

mod build_cache;
mod cleanup;
mod containers;
mod images;
mod volumes;

use std::ops::Range;
use std::time::{SystemTime, UNIX_EPOCH};

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Cell, Padding, Paragraph, Row, Table, TableState, Wrap};

use super::{
    centered, dialog_text_origin, dialog_text_width, key_hints, layout_hitboxes, render_dialog,
    render_question, rows_below_header, scroll_into_view, spinner, status_line, truncate_left,
};
use crate::app::{DockerOverlay, DockerTab, DockerView, ListCursor, MarkedBatch, Removable};
use crate::docker::{CleanupOption, Container, parse_rfc3339};
use crate::format::{human_age, human_count, human_size_decimal};

/// Rows of the details panel, borders included.
const DETAILS_HEIGHT: u16 = 11;

pub fn render(frame: &mut Frame, header: Rect, body: Rect, tab: &mut DockerTab) {
    render_header(frame, header, tab);
    let [main, footer] = Layout::vertical([Constraint::Fill(1), Constraint::Length(1)]).areas(body);
    render_footer(frame, footer, tab);

    if tab.snapshot.is_none() {
        tab.view_hitboxes.clear();
        render_placeholder(frame, main, tab);
        return;
    }
    let [table, details] =
        Layout::vertical([Constraint::Fill(1), Constraint::Length(DETAILS_HEIGHT)]).areas(main);
    let block = view_block(tab, table);
    match tab.view {
        DockerView::Images => images::render(frame, table, details, block, tab),
        DockerView::Containers => containers::render(frame, table, details, block, tab),
        DockerView::Volumes => volumes::render(frame, table, details, block, tab),
        DockerView::BuildCache => build_cache::render(frame, table, details, block, tab),
    }
    render_overlay(frame, tab);
}

/// The table's frame, with the views as its title; records where each
/// view's name is drawn.
fn view_block(tab: &mut DockerTab, area: Rect) -> Block<'static> {
    let mut spans = vec![Span::raw(" ")];
    let mut targets = vec![None];
    for view in DockerView::ALL {
        let label = format!(" {} {} ", view.label(), human_count(tab.len(view) as u64));
        spans.push(if view == tab.view {
            Span::styled(label, Style::new().fg(Color::Black).bg(Color::Cyan).bold())
        } else {
            Span::raw(label).dim()
        });
        targets.push(Some(view));
        spans.push(Span::raw(" "));
        targets.push(None);
    }
    // The title starts right after the top-left corner.
    let title_area = Rect::new(area.x + 1, area.y, area.width.saturating_sub(2), 1);
    let widths: Vec<usize> = spans.iter().map(Span::width).collect();
    tab.view_hitboxes = layout_hitboxes(title_area, &widths)
        .into_iter()
        .zip(targets)
        .filter_map(|(area, view)| Some((area, view?)))
        .collect();
    Block::bordered().title(Line::from(spans))
}

/// A table column: its header and width.
struct Column {
    title: &'static str,
    width: Constraint,
    right_aligned: bool,
}

const fn column(title: &'static str, width: Constraint) -> Column {
    Column {
        title,
        width,
        right_aligned: false,
    }
}

const fn right(title: &'static str, width: Constraint) -> Column {
    Column {
        title,
        width,
        right_aligned: true,
    }
}

/// What a view's table shows besides its rows.
struct Listing<'a> {
    columns: &'a [Column],
    /// Number of entries.
    len: usize,
    /// Shown instead of the table when there are no entries.
    empty: Line<'static>,
}

/// Draws a scrolling table in `block`, building only the visible rows with
/// `rows`, and records where they are for the mouse.
fn render_list(
    frame: &mut Frame,
    area: Rect,
    block: Block,
    cursor: &mut ListCursor,
    listing: Listing,
    rows: impl FnOnce(Range<usize>) -> Vec<Row<'static>>,
) {
    let Listing {
        columns,
        len,
        empty,
    } = listing;
    let position = format!("{}/{}", (cursor.selected + 1).min(len), len);
    let corner = match cursor.marked.len() {
        0 => format!(" {position} "),
        n => format!(" {n} marked · {position} "),
    };
    let block = block.title_bottom(Line::from(corner).right_aligned());
    if len == 0 {
        cursor.rows = Rect::default();
        frame.render_widget(Paragraph::new(empty).block(block), area);
        return;
    }

    let row_area = rows_below_header(block.inner(area));
    cursor.rows = row_area;
    cursor.height = row_area.height as usize;
    cursor.offset = scroll_into_view(cursor.selected, cursor.offset, cursor.height);
    let visible = cursor.offset..(cursor.offset + cursor.height).min(len);

    let header = Row::new(columns.iter().map(|c| {
        let title = Line::from(c.title);
        Cell::from(if c.right_aligned {
            title.right_aligned()
        } else {
            title
        })
    }))
    .bold()
    .underlined();
    let table = Table::new(rows(visible), columns.iter().map(|c| c.width))
        .header(header)
        .block(block)
        .row_highlight_style(Style::new().add_modifier(Modifier::REVERSED));
    let mut state = TableState::default();
    state.select(Some(cursor.selected - cursor.offset));
    frame.render_stateful_widget(table, area, &mut state);
}

fn render_details(frame: &mut Frame, area: Rect, lines: Option<Vec<Line<'static>>>) {
    let block = Block::bordered().title(" Details ");
    match lines {
        Some(lines) => frame.render_widget(Paragraph::new(lines).block(block), area),
        None => frame.render_widget(block, area),
    }
}

/// A line of the details panel: a dimmed label, then its value.
fn field(label: &str, value: Vec<Span<'static>>) -> Line<'static> {
    let mut spans = vec![Span::raw(format!("{label:<11}")).dim()];
    spans.extend(value);
    Line::from(spans)
}

fn status_span(label: &str, color: Color) -> Span<'static> {
    Span::styled(format!("● {label}"), Style::new().fg(color))
}

/// How many entries are in each status, for the bottom of a table.
fn counts_line(counts: impl IntoIterator<Item = (&'static str, usize, Color)>) -> Line<'static> {
    let mut spans = vec![Span::raw(" ")];
    for (label, n, color) in counts {
        spans.push(Span::styled(
            format!("● {n} {label}  "),
            Style::new().fg(color),
        ));
    }
    Line::from(spans)
}

/// "1 running, 2 stopped", or a dash when no container uses it.
fn users_summary(containers: &[Container]) -> Line<'static> {
    let total = containers.len();
    let active = containers.iter().filter(|c| c.is_active()).count();
    match (total, active) {
        (0, _) => Line::from("—").dim(),
        (t, a) if t == a => Line::from(format!("{t} running")),
        (t, 0) => Line::from(format!("{t} stopped")),
        (t, a) => Line::from(format!("{a} running, {} stopped", t - a)),
    }
}

/// "web (running), db (exited)", or a dimmed "none".
fn users_list(containers: &[Container]) -> Span<'static> {
    if containers.is_empty() {
        return Span::raw("none").dim();
    }
    let list: Vec<String> = containers
        .iter()
        .map(|c| format!("{} ({})", c.name, c.state))
        .collect();
    Span::raw(list.join(", "))
}

/// A size, or a dash when Docker could not measure it.
fn size_text(size: Option<u64>) -> String {
    size.map_or_else(|| "—".to_owned(), human_size_decimal)
}

fn size_cell(size: Option<u64>) -> Cell<'static> {
    Cell::from(Line::from(size_text(size)).right_aligned())
}

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

/// "3 weeks ago" for an RFC 3339 time, or a dash when Docker has no
/// meaningful date (some reproducible builds use the epoch or year 1).
fn age(time: Option<&str>, now: i64) -> String {
    time.and_then(parse_rfc3339)
        .filter(|&t| t > 0)
        .map_or_else(|| "—".to_owned(), |t| human_age(now - t))
}

/// `2024-10-02T17:55:35.123Z` -> `2024-10-02 17:55:35 UTC`; also accepts
/// Go's `2024-10-02 17:55:35.123 +0000 UTC`, used by `docker system df`.
fn display_date(raw: &str) -> String {
    let utc = raw.ends_with('Z') || raw.ends_with(" UTC");
    match (raw.get(..10), raw.get(11..19)) {
        (Some(date), Some(time)) if utc => format!("{date} {time} UTC"),
        (Some(date), Some(time)) => format!("{date} {time}"),
        _ => raw.to_owned(),
    }
}

fn render_header(frame: &mut Frame, area: Rect, tab: &DockerTab) {
    let mut spans = Vec::new();
    if let Some(snapshot) = &tab.snapshot {
        let totals = &snapshot.totals;
        let (noun, usage) = match tab.view {
            DockerView::Images => ("images", &totals.images),
            DockerView::Containers => ("containers", &totals.containers),
            DockerView::Volumes => ("volumes", &totals.volumes),
            DockerView::BuildCache => ("build cache records", &totals.build_cache),
        };
        spans.push(Span::raw(format!("{} {noun}", human_count(tab.len(tab.view) as u64))).bold());
        if let Some(usage) = usage {
            spans.push(
                Span::raw(format!(
                    " · {} on disk · {} reclaimable",
                    usage.size, usage.reclaimable
                ))
                .dim(),
            );
        }
    }
    if let Some(job) = &tab.loading {
        spans.push(
            Span::raw(format!(
                " {} reading from Docker…",
                spinner(job.started.elapsed())
            ))
            .dim(),
        );
    }
    frame.render_widget(Line::from(spans), area);
}

/// Shown until the first successful read: progress or the error.
fn render_placeholder(frame: &mut Frame, area: Rect, tab: &DockerTab) {
    let (lines, color) = if let Some(job) = &tab.loading {
        let text = format!("{} Reading from Docker…", spinner(job.started.elapsed()));
        (vec![Line::from(text).bold()], Color::Reset)
    } else if let Some(error) = &tab.error {
        let mut lines = vec![
            Line::from("Cannot read from Docker").bold(),
            Line::default(),
        ];
        lines.extend(error.lines().map(|line| Line::from(line.to_owned())));
        lines.push(Line::default());
        lines.push(Line::from("Press r to try again.").dim());
        (lines, Color::Red)
    } else {
        return;
    };
    let width = area.width.saturating_sub(4).min(90);
    // Long error lines wrap: leave room for them.
    let text_width = width.saturating_sub(4).max(1) as usize;
    let wrapped: usize = lines
        .iter()
        .map(|line| line.width().div_ceil(text_width).max(1))
        .sum();
    let area = centered(area, width, wrapped as u16 + 4);
    let block = Block::bordered()
        .title(" Docker ")
        .border_style(Style::new().fg(color))
        .padding(Padding::uniform(1));
    frame.render_widget(
        Paragraph::new(lines)
            .block(block)
            .wrap(Wrap { trim: false }),
        area,
    );
}

fn render_footer(frame: &mut Frame, area: Rect, tab: &DockerTab) {
    let line = match (&tab.status, &tab.error, &tab.snapshot) {
        (Some(status), _, _) => status_line(status),
        // A failed refresh keeps the old lists on screen and explains why here.
        (None, Some(error), Some(_)) => {
            let first = error.lines().next().unwrap_or_default();
            Line::from(format!(" ✗ Refresh failed: {first}"))
                .red()
                .bold()
        }
        _ => {
            let mut keys = vec![("F1", "help"), ("↑↓", "move"), ("←→", "view")];
            match tab.view {
                DockerView::Images | DockerView::Containers => {
                    keys.extend([("space", "mark"), ("d", "remove")]);
                }
                DockerView::Volumes => keys.extend([("space", "mark"), ("d", "delete")]),
                DockerView::BuildCache => keys.push(("p", "prune")),
            }
            keys.extend([
                ("c", "clean up"),
                ("r", "refresh"),
                ("⇥", "disk"),
                ("s", "settings"),
                ("q", "quit"),
            ]);
            key_hints(&keys)
        }
    };
    frame.render_widget(line, area);
}

/// Dialog title, progress message and confirm button, for each kind of
/// removal.
fn removal_words(target: &Removable) -> (&'static str, &'static str, &'static str) {
    match target {
        Removable::Image(_) => ("Remove image", "Removing the image…", "Remove"),
        Removable::Container(_) => ("Remove container", "Removing the container…", "Remove"),
        Removable::Volume(_) => ("Delete volume", "Deleting the volume…", "Delete"),
        Removable::BuildCache { .. } => ("Prune build cache", "Pruning the build cache…", "Prune"),
    }
}

fn render_overlay(frame: &mut Frame, tab: &mut DockerTab) {
    let text_width = dialog_text_width(frame.area());
    // Each cleanup option counts what it would remove with the others as ticked.
    let cleanup_counts = match &tab.overlay {
        Some(DockerOverlay::Cleanup(dialog)) => CleanupOption::ALL.map(|option| {
            tab.cleanup_plan(dialog.selection.with(option, true))
                .count_and_size(option)
        }),
        _ => [(0, 0); 3],
    };
    let Some(overlay) = &mut tab.overlay else {
        return;
    };
    match overlay {
        DockerOverlay::ConfirmRemove { target, question } => {
            let lines = match &*target {
                Removable::Image(image) => images::confirm_lines(image, text_width),
                Removable::Container(container) => containers::confirm_lines(container, text_width),
                Removable::Volume(volume) => volumes::confirm_lines(volume, text_width),
                Removable::BuildCache { records, size } => {
                    build_cache::confirm_lines(*records, *size)
                }
            };
            let (title, _, confirm) = removal_words(target);
            render_question(frame, title, lines, question, confirm);
        }
        DockerOverlay::ConfirmMarked { batch, question } => {
            let (title, confirm) = match batch.view {
                DockerView::Volumes => ("Delete volumes", "Delete"),
                DockerView::Containers => ("Remove containers", "Remove"),
                _ => ("Remove images", "Remove"),
            };
            render_question(
                frame,
                title,
                marked_lines(batch, text_width),
                question,
                confirm,
            );
        }
        DockerOverlay::Removing(job) => {
            let (title, progress, _) = removal_words(&job.target);
            let lines = vec![
                Line::from(format!("{} {progress}", spinner(job.started.elapsed()))).bold(),
                Line::default(),
                Line::from(truncate_left(&job.target.label(), text_width)),
            ];
            render_dialog(frame, title, lines);
        }
        DockerOverlay::Cleanup(dialog) => {
            let lines = cleanup::dialog_lines(dialog, cleanup_counts);
            let area = render_question(
                frame,
                "Clean up Docker",
                lines,
                &mut dialog.question,
                "Remove ticked",
            );
            // Record where each option's row is, for clicks.
            let (x, y) = dialog_text_origin(area);
            dialog.option_rows = (0..CleanupOption::ALL.len())
                .map(|i| {
                    let row = y + (cleanup::FIRST_OPTION_LINE + i) as u16;
                    (Rect::new(x, row, area.width.saturating_sub(4), 1), i)
                })
                .collect();
        }
        DockerOverlay::CleaningUp(job) => {
            render_dialog(frame, job.title, cleanup::progress_lines(job));
        }
    }
}

/// Most entries listed when removing the marked ones.
const DIALOG_ENTRIES: usize = 5;
/// Most skipped entries listed, with their reasons.
const DIALOG_SKIPPED: usize = 3;

/// What the confirmation says about removing the marked entries of a view.
fn marked_lines(batch: &MarkedBatch, text_width: usize) -> Vec<Line<'static>> {
    let plan = &batch.plan;
    let (labels, size, noun): (Vec<String>, u64, &str) = match batch.view {
        DockerView::Containers => (
            plan.containers.iter().map(|c| c.name.clone()).collect(),
            plan.containers.iter().map(|c| c.size_rw).sum(),
            "container",
        ),
        DockerView::Volumes => (
            plan.volumes.iter().map(|v| v.label().to_owned()).collect(),
            plan.volumes.iter().filter_map(|v| v.size).sum(),
            "volume",
        ),
        _ => (
            plan.images.iter().map(|i| i.label().to_owned()).collect(),
            plan.images.iter().map(|i| i.size).sum(),
            "image",
        ),
    };
    let plural = |n: usize| if n == 1 { "" } else { "s" };
    let n = labels.len();
    let question = match batch.view {
        DockerView::Volumes => format!("Delete {n} marked volume{} and their data?", plural(n)),
        _ => format!("Remove {n} marked {noun}{}?", plural(n)),
    };

    let mut lines = vec![Line::from(question).bold(), Line::default()];
    for label in labels.iter().take(DIALOG_ENTRIES) {
        lines.push(Line::from(truncate_left(label, text_width)));
    }
    if n > DIALOG_ENTRIES {
        lines.push(Line::from(format!("and {} more", n - DIALOG_ENTRIES)).dim());
    }
    lines.push(Line::from(format!("{} in all", size_text(Some(size)))).dim());

    let skipped = batch.skipped.len();
    if skipped > 0 {
        lines.push(Line::default());
        lines.push(
            Line::from(format!(
                "{skipped} marked {noun}{} left alone:",
                plural(skipped)
            ))
            .yellow(),
        );
        for reason in batch.skipped.iter().take(DIALOG_SKIPPED) {
            lines.push(Line::from(truncate_right(reason, text_width)).dim());
        }
        if skipped > DIALOG_SKIPPED {
            lines.push(Line::from(format!("and {} more", skipped - DIALOG_SKIPPED)).dim());
        }
    }

    lines.push(Line::default());
    lines.push(match batch.view {
        DockerView::Volumes => Line::from("The data is deleted for good: volumes have no trash.")
            .red()
            .bold(),
        DockerView::Containers => {
            Line::from("The files they added or changed go with them; their volumes stay.").dim()
        }
        _ => Line::from("Layers shared with other images stay on disk.").dim(),
    });
    lines
}

/// Shortens `text` to at most `max` characters by cutting its end.
fn truncate_right(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let kept: String = text.chars().take(max.saturating_sub(1)).collect();
    format!("{kept}…")
}

/// A list's first cell: with a check mark and in yellow when marked.
fn mark(line: Line<'static>, marked: bool) -> Line<'static> {
    if !marked {
        return line;
    }
    let style = line.style.patch(Style::new().fg(Color::Yellow));
    let mut spans = vec![Span::styled("✓ ", Style::new().fg(Color::Yellow).bold())];
    spans.extend(line.spans);
    Line::from(spans).style(style)
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(super) fn text(line: &Line) -> String {
        line.spans.iter().map(|s| s.content.as_ref()).collect()
    }

    fn containers(states: &[&str]) -> Vec<Container> {
        states
            .iter()
            .map(|s| Container {
                name: "c".into(),
                state: (*s).into(),
                ..Container::default()
            })
            .collect()
    }

    #[test]
    fn user_summaries() {
        assert_eq!(text(&users_summary(&[])), "—");
        assert_eq!(
            text(&users_summary(&containers(&["running", "paused"]))),
            "2 running"
        );
        assert_eq!(text(&users_summary(&containers(&["exited"]))), "1 stopped");
        assert_eq!(
            text(&users_summary(&containers(&[
                "running", "exited", "created"
            ]))),
            "1 running, 2 stopped"
        );
        assert_eq!(
            users_list(&containers(&["running", "exited"])).content,
            "c (running), c (exited)"
        );
    }

    #[test]
    fn ages_dates_and_sizes() {
        let created = parse_rfc3339("2024-10-02T17:55:35Z").unwrap();
        assert_eq!(
            age(Some("2024-10-02T17:55:35Z"), created + 3 * 86_400),
            "3 days ago"
        );
        assert_eq!(age(Some("1970-01-01T00:00:00Z"), created), "—");
        assert_eq!(age(None, created), "—");

        assert_eq!(
            display_date("2024-10-02T17:55:35.123Z"),
            "2024-10-02 17:55:35 UTC"
        );
        assert_eq!(
            display_date("2024-10-02T19:55:35+02:00"),
            "2024-10-02 19:55:35"
        );
        assert_eq!(
            display_date("2026-11-28 08:45:51.666861078 +0000 UTC"),
            "2026-11-28 08:45:51 UTC"
        );
        assert_eq!(display_date("bogus"), "bogus");

        assert_eq!(size_text(None), "—");
        assert_eq!(size_text(Some(15_000_000)), "15.0 MB");
    }
}
