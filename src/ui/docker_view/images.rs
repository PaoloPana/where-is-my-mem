//! The images view.

use ratatui::Frame;
use ratatui::layout::{Constraint, Rect};
use ratatui::style::{Color, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Cell, Row};

use super::{
    Column, Listing, age, column, counts_line, display_date, field, mark, render_details,
    render_list, right, status_span, unix_now, users_list, users_summary,
};
use crate::app::DockerTab;
use crate::docker::{Image, ImageStatus};
use crate::format::{human_count, human_size_decimal};
use crate::i18n::{tr, tr_key};
use crate::ui::truncate_left;

const COLUMNS: [Column; 6] = [
    column(tr_key!("Image"), Constraint::Fill(1)),
    column(tr_key!("ID"), Constraint::Length(12)),
    column(tr_key!("Created"), Constraint::Length(15)),
    right(tr_key!("Size"), Constraint::Length(10)),
    column(tr_key!("Containers"), Constraint::Length(21)),
    column(tr_key!("Status"), Constraint::Length(11)),
];

fn color(status: ImageStatus) -> Color {
    match status {
        ImageStatus::InUse => Color::Green,
        ImageStatus::Stopped => Color::Yellow,
        ImageStatus::Unused => Color::LightBlue,
        ImageStatus::Dangling => Color::Red,
    }
}

fn status(image: &Image) -> Span<'static> {
    let status = image.status();
    super::status_span(status.label(), color(status))
}

pub(super) fn render(
    frame: &mut Frame,
    table: Rect,
    details: Rect,
    block: Block,
    tab: &mut DockerTab,
) {
    let images = tab.snapshot.as_ref().map_or(&[][..], |s| &s.images);
    let counts = ImageStatus::ALL.map(|s| {
        let n = images.iter().filter(|i| i.status() == s).count();
        (s.label(), n, color(s))
    });
    let now = unix_now();
    let marked = tab.images.marked.clone();
    render_list(
        frame,
        table,
        block.title_bottom(counts_line(counts)),
        &mut tab.images,
        Listing {
            columns: &COLUMNS,
            len: images.len(),
            empty: Line::from(tr!("No images.")).dim(),
        },
        |range| {
            images[range]
                .iter()
                .map(|image| {
                    Row::new(vec![
                        Cell::from(mark(name_line(image), marked.contains(&image.id))),
                        Cell::from(image.short_id().to_owned()),
                        Cell::from(age(image.created.as_deref(), now)),
                        Cell::from(Line::from(human_size_decimal(image.size)).right_aligned()),
                        Cell::from(users_summary(&image.containers)),
                        Cell::from(status(image)),
                    ])
                })
                .collect()
        },
    );
    render_details(
        frame,
        details,
        images
            .get(tab.images.selected)
            .map(|i| detail_lines(i, now)),
    );
}

fn detail_lines(image: &Image, now: i64) -> Vec<Line<'static>> {
    let status_value = image.status();
    let tags = if image.tags.is_empty() {
        Span::raw(tr!("none")).dim()
    } else {
        Span::raw(image.tags.join(", "))
    };
    let created = match &image.created {
        Some(raw) => format!("{} ({})", display_date(raw), age(Some(raw), now)),
        None => tr!("unknown").to_owned(),
    };
    let removable = if image.removal_blocker().is_none() {
        tr!("  Press d to remove it.")
    } else {
        ""
    };
    vec![
        field(
            tr!("Status"),
            vec![
                status_span(status_value.label(), color(status_value)).bold(),
                Span::raw(format!("  {}", status_value.explanation())),
                Span::raw(removable).dim(),
            ],
        ),
        field(tr!("Tags"), vec![tags]),
        field(tr!("ID"), vec![Span::raw(image.id.clone())]),
        field(tr!("Created"), vec![Span::raw(created)]),
        field(
            tr!("Size"),
            vec![
                Span::raw(human_size_decimal(image.size)).bold(),
                Span::raw(tr!(" ({} bytes)", human_count(image.size))).dim(),
            ],
        ),
        field(tr!("Containers"), vec![users_list(&image.containers)]),
        Line::default(),
        Line::from(tr!(
            "Sizes include layers shared with other images; the total at the top counts them once."
        ))
        .dim(),
    ]
}

/// Most tags listed in the removal dialog.
const DIALOG_TAGS: usize = 3;

/// The removal confirmation.
pub(super) fn confirm_lines(image: &Image, text_width: usize) -> Vec<Line<'static>> {
    let mut lines = vec![
        Line::from(if image.tags.len() > 1 {
            tr!("Remove this image and its {} tags?", image.tags.len())
        } else {
            tr!("Remove this image?").to_owned()
        })
        .bold(),
        Line::default(),
    ];
    if image.tags.is_empty() {
        lines.push(Line::from(tr!("<none> (untagged)")));
    }
    for tag in image.tags.iter().take(DIALOG_TAGS) {
        lines.push(Line::from(truncate_left(tag, text_width)));
    }
    if image.tags.len() > DIALOG_TAGS {
        lines.push(Line::from(tr!("and {} more", image.tags.len() - DIALOG_TAGS)).dim());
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
        Line::from(tr!("Layers shared with other images stay on disk.")).dim(),
        Line::from(tr!("To get it back, pull or build it again.")).dim(),
    ]);
    lines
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::docker_view::tests::text;

    fn image(tags: &[&str]) -> Image {
        Image {
            id: "sha256:0123456789abcdef".into(),
            tags: tags.iter().map(|t| t.to_string()).collect(),
            created: None,
            size: 1,
            containers: vec![],
        }
    }

    #[test]
    fn names_with_extra_tags() {
        assert_eq!(text(&name_line(&image(&[]))), "<none>");
        assert_eq!(text(&name_line(&image(&["a:1"]))), "a:1");
        assert_eq!(text(&name_line(&image(&["a:1", "a:2", "b:1"]))), "a:1 +2");
    }

    #[test]
    fn details_offer_removal_only_when_possible() {
        let lines = detail_lines(&image(&["a:1"]), 0);
        assert!(text(&lines[0]).contains("Press d to remove it."));
        assert_eq!(text(&lines[3]), format!("{:<11}unknown", "Created"));
    }
}
