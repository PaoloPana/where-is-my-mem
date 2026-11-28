//! The Docker tab: images by size, what uses them, and details on the
//! selected one.
//!
//! ```text
//! ┌ tabs │ image count, Docker's own totals ─────────────────────┐
//! │ images table: name, ID, created, size, containers, status    │
//! ├──────────────────────────────────────────────────────────────┤
//! │ details of the selected image                                │
//! └ footer: key bindings or status ──────────────────────────────┘
//! ```
//!
//! The removal confirmation is drawn on top.

use std::time::{SystemTime, UNIX_EPOCH};

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Cell, Paragraph, Row, Table, TableState, Wrap};

use super::{
    centered, confirm_hint, dialog_text_width, key_hints, render_dialog, rows_below_header,
    scroll_into_view, spinner, status_line, truncate_left,
};
use crate::app::{DockerOverlay, DockerTab};
use crate::docker::{Image, ImageStatus, parse_rfc3339};
use crate::format::{human_age, human_count, human_size_decimal};

const STATUSES: [ImageStatus; 4] = [
    ImageStatus::InUse,
    ImageStatus::Stopped,
    ImageStatus::Unused,
    ImageStatus::Dangling,
];

pub fn render(frame: &mut Frame, header: Rect, body: Rect, tab: &mut DockerTab) {
    render_header(frame, header, tab);
    let [main, footer] = Layout::vertical([Constraint::Fill(1), Constraint::Length(1)]).areas(body);
    render_footer(frame, footer, tab);

    if tab.snapshot.is_none() {
        render_placeholder(frame, main, tab);
        return;
    }
    let [table, details] =
        Layout::vertical([Constraint::Fill(1), Constraint::Length(10)]).areas(main);
    render_table(frame, table, tab);
    render_details(frame, details, tab);
    render_overlay(frame, tab);
}

/// Most tags listed in the removal dialog.
const DIALOG_TAGS: usize = 3;

fn render_overlay(frame: &mut Frame, tab: &DockerTab) {
    let Some(overlay) = &tab.overlay else {
        return;
    };
    let text_width = dialog_text_width(frame.area());
    let lines = match overlay {
        DockerOverlay::ConfirmRemove { image } => {
            let mut lines = vec![
                Line::from(if image.tags.len() > 1 {
                    format!("Remove this image and its {} tags?", image.tags.len())
                } else {
                    "Remove this image?".to_owned()
                })
                .bold(),
                Line::default(),
            ];
            if image.tags.is_empty() {
                lines.push(Line::from("<none> (untagged)"));
            }
            for tag in image.tags.iter().take(DIALOG_TAGS) {
                lines.push(Line::from(truncate_left(tag, text_width)));
            }
            if image.tags.len() > DIALOG_TAGS {
                lines
                    .push(Line::from(format!("and {} more", image.tags.len() - DIALOG_TAGS)).dim());
            }
            lines.extend([
                Line::from(format!(
                    "{} · {} · {}",
                    image.short_id(),
                    human_size_decimal(image.size),
                    image.status().label()
                ))
                .dim(),
                Line::default(),
                Line::from("Layers shared with other images stay on disk.").dim(),
                Line::from("To get it back, pull or build it again.").dim(),
                Line::default(),
                confirm_hint("remove"),
            ]);
            lines
        }
        DockerOverlay::Removing(job) => vec![
            Line::from(format!(
                "{} Removing the image…",
                spinner(job.started.elapsed())
            ))
            .bold(),
            Line::default(),
            Line::from(truncate_left(job.image.label(), text_width)),
        ],
    };
    render_dialog(frame, "Remove image", lines);
}

fn status_color(status: ImageStatus) -> Color {
    match status {
        ImageStatus::InUse => Color::Green,
        ImageStatus::Stopped => Color::Yellow,
        ImageStatus::Unused => Color::LightBlue,
        ImageStatus::Dangling => Color::Red,
    }
}

fn status_span(status: ImageStatus) -> Span<'static> {
    Span::styled(
        format!("● {}", status.label()),
        Style::new().fg(status_color(status)),
    )
}

fn render_header(frame: &mut Frame, area: Rect, tab: &DockerTab) {
    let mut spans = Vec::new();
    if let Some(snapshot) = &tab.snapshot {
        spans.push(
            Span::raw(format!(
                "{} images",
                human_count(snapshot.images.len() as u64)
            ))
            .bold(),
        );
        if let Some(usage) = &snapshot.usage {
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
        let text = format!(
            "{} Reading images from Docker…",
            spinner(job.started.elapsed())
        );
        (vec![Line::from(text).bold()], Color::Reset)
    } else if let Some(error) = &tab.error {
        let mut lines = vec![
            Line::from("Cannot read images from Docker").bold(),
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
        .padding(ratatui::widgets::Padding::uniform(1));
    frame.render_widget(
        Paragraph::new(lines)
            .block(block)
            .wrap(Wrap { trim: false }),
        area,
    );
}

fn render_table(frame: &mut Frame, area: Rect, tab: &mut DockerTab) {
    let count = tab.images().len();
    let mut counts = vec![Span::raw(" ")];
    for status in STATUSES {
        let n = tab.images().iter().filter(|i| i.status() == status).count();
        counts.push(Span::styled(
            format!("● {n} {}  ", status.label()),
            Style::new().fg(status_color(status)),
        ));
    }
    let block = Block::bordered()
        .title(" Images ")
        .title_bottom(Line::from(counts))
        .title_bottom(
            Line::from(format!(" {}/{} ", (tab.selected + 1).min(count), count)).right_aligned(),
        );

    if count == 0 {
        tab.rows_area = Rect::default();
        let message = Paragraph::new(Line::from("No images.").dim()).block(block);
        frame.render_widget(message, area);
        return;
    }

    let rows = rows_below_header(block.inner(area));
    tab.rows_area = rows;
    let height = rows.height as usize;
    tab.list_height = height;
    tab.list_offset = scroll_into_view(tab.selected, tab.list_offset, height);

    let now = unix_now();
    let rows = tab
        .images()
        .iter()
        .skip(tab.list_offset)
        .take(height)
        .map(|image| {
            Row::new(vec![
                Cell::from(name_line(image)),
                Cell::from(image.short_id().to_owned()),
                Cell::from(created_age(image, now)),
                Cell::from(Line::from(human_size_decimal(image.size)).right_aligned()),
                Cell::from(containers_summary(image)),
                Cell::from(status_span(image.status())),
            ])
        });
    let header = Row::new(vec![
        Cell::from("Image"),
        Cell::from("ID"),
        Cell::from("Created"),
        Cell::from(Line::from("Size").right_aligned()),
        Cell::from("Containers"),
        Cell::from("Status"),
    ])
    .bold()
    .underlined();
    let table = Table::new(
        rows,
        [
            Constraint::Fill(1),
            Constraint::Length(12),
            Constraint::Length(15),
            Constraint::Length(10),
            Constraint::Length(21),
            Constraint::Length(11),
        ],
    )
    .header(header)
    .block(block)
    .row_highlight_style(Style::new().add_modifier(Modifier::REVERSED));

    let mut state = TableState::default();
    state.select(Some(tab.selected - tab.list_offset));
    frame.render_stateful_widget(table, area, &mut state);
}

fn render_details(frame: &mut Frame, area: Rect, tab: &DockerTab) {
    let block = Block::bordered().title(" Details ");
    let Some(image) = tab.selected_image() else {
        frame.render_widget(block, area);
        return;
    };
    let field = |label: &str, value: Vec<Span<'static>>| {
        let mut spans = vec![Span::raw(format!("{label:<11}")).dim()];
        spans.extend(value);
        Line::from(spans)
    };
    let status = image.status();

    let tags = if image.tags.is_empty() {
        Span::raw("none").dim()
    } else {
        Span::raw(image.tags.join(", "))
    };
    let created = match &image.created {
        Some(raw) => format!("{} ({})", display_date(raw), created_age(image, unix_now())),
        None => "unknown".to_owned(),
    };
    let containers = if image.containers.is_empty() {
        Span::raw("none").dim()
    } else {
        let list: Vec<String> = image
            .containers
            .iter()
            .map(|c| format!("{} ({})", c.name, c.state))
            .collect();
        Span::raw(list.join(", "))
    };

    let lines = vec![
        field(
            "Status",
            vec![
                status_span(status).bold(),
                Span::raw(format!("  {}", status.explanation())),
                Span::raw(if image.removal_blocker().is_none() {
                    "  Press d to remove it."
                } else {
                    ""
                })
                .dim(),
            ],
        ),
        field("Tags", vec![tags]),
        field("ID", vec![Span::raw(image.id.clone())]),
        field("Created", vec![Span::raw(created)]),
        field(
            "Size",
            vec![
                Span::raw(human_size_decimal(image.size)).bold(),
                Span::raw(format!(" ({} bytes)", human_count(image.size))).dim(),
            ],
        ),
        field("Containers", vec![containers]),
        Line::default(),
        Line::from(
            "Sizes include layers shared with other images; the total at the top counts them once.",
        )
        .dim(),
    ];
    frame.render_widget(Paragraph::new(lines).block(block), area);
}

fn render_footer(frame: &mut Frame, area: Rect, tab: &DockerTab) {
    let line = match (&tab.status, &tab.error, &tab.snapshot) {
        (Some(status), _, _) => status_line(status),
        // A failed refresh keeps the old list on screen and explains why here.
        (None, Some(error), Some(_)) => {
            let first = error.lines().next().unwrap_or_default();
            Line::from(format!(" ✗ Refresh failed: {first}"))
                .red()
                .bold()
        }
        _ => key_hints(&[
            ("↑↓", "move"),
            ("d", "remove"),
            ("r", "refresh"),
            ("⇥", "disk"),
            ("q", "quit"),
        ]),
    };
    frame.render_widget(line, area);
}

/// First tag, plus how many more there are.
fn name_line(image: &Image) -> Line<'static> {
    if image.tags.is_empty() {
        return Line::from("<none>").dim();
    }
    let mut spans = vec![Span::raw(image.name().to_owned())];
    if image.tags.len() > 1 {
        spans.push(Span::raw(format!(" +{}", image.tags.len() - 1)).dim());
    }
    Line::from(spans)
}

fn containers_summary(image: &Image) -> Line<'static> {
    let total = image.containers.len();
    let active = image.active_containers();
    match (total, active) {
        (0, _) => Line::from("—").dim(),
        (t, a) if t == a => Line::from(format!("{t} running")),
        (t, 0) => Line::from(format!("{t} stopped")),
        (t, a) => Line::from(format!("{a} running, {} stopped", t - a)),
    }
}

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

/// "3 weeks ago", or a dash when Docker has no meaningful date (some
/// reproducible builds use the epoch or year 1).
fn created_age(image: &Image, now: i64) -> String {
    image
        .created
        .as_deref()
        .and_then(parse_rfc3339)
        .filter(|&created| created > 0)
        .map_or_else(|| "—".to_owned(), |created| human_age(now - created))
}

/// `2024-10-02T17:55:35.123Z` -> `2024-10-02 17:55:35 UTC`.
fn display_date(raw: &str) -> String {
    match (raw.get(..10), raw.get(11..19)) {
        (Some(date), Some(time)) if raw.ends_with('Z') => format!("{date} {time} UTC"),
        (Some(date), Some(time)) => format!("{date} {time}"),
        _ => raw.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::docker::Container;

    fn image(tags: &[&str], states: &[&str]) -> Image {
        Image {
            id: "sha256:0123456789abcdef".into(),
            tags: tags.iter().map(|t| t.to_string()).collect(),
            created: Some("2024-10-02T17:55:35Z".into()),
            size: 1,
            containers: states
                .iter()
                .map(|s| Container {
                    name: "c".into(),
                    state: s.to_string(),
                })
                .collect(),
        }
    }

    fn text(line: &Line) -> String {
        line.spans.iter().map(|s| s.content.as_ref()).collect()
    }

    #[test]
    fn container_summaries() {
        assert_eq!(text(&containers_summary(&image(&["a"], &[]))), "—");
        assert_eq!(
            text(&containers_summary(&image(&["a"], &["running", "paused"]))),
            "2 running"
        );
        assert_eq!(
            text(&containers_summary(&image(&["a"], &["exited"]))),
            "1 stopped"
        );
        assert_eq!(
            text(&containers_summary(&image(
                &["a"],
                &["running", "exited", "created"]
            ))),
            "1 running, 2 stopped"
        );
    }

    #[test]
    fn names_with_extra_tags() {
        assert_eq!(text(&name_line(&image(&[], &[]))), "<none>");
        assert_eq!(text(&name_line(&image(&["a:1"], &[]))), "a:1");
        assert_eq!(
            text(&name_line(&image(&["a:1", "a:2", "b:1"], &[]))),
            "a:1 +2"
        );
    }

    #[test]
    fn ages_and_dates() {
        let created = parse_rfc3339("2024-10-02T17:55:35Z").unwrap();
        assert_eq!(
            created_age(&image(&[], &[]), created + 3 * 86_400),
            "3 days ago"
        );
        let mut epoch = image(&[], &[]);
        epoch.created = Some("1970-01-01T00:00:00Z".into());
        assert_eq!(created_age(&epoch, created), "—");
        epoch.created = None;
        assert_eq!(created_age(&epoch, created), "—");

        assert_eq!(
            display_date("2024-10-02T17:55:35.123Z"),
            "2024-10-02 17:55:35 UTC"
        );
        assert_eq!(
            display_date("2024-10-02T19:55:35+02:00"),
            "2024-10-02 19:55:35"
        );
        assert_eq!(display_date("bogus"), "bogus");
    }
}
