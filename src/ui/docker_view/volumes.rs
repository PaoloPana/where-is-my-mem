//! The volumes view.

use ratatui::Frame;
use ratatui::layout::{Constraint, Rect};
use ratatui::style::{Color, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Cell, Row};

use super::{
    Column, Listing, column, counts_line, field, mark, render_details, render_list, right,
    size_cell, size_text, status_span, users_list, users_summary,
};
use crate::app::DockerTab;
use crate::docker::{Volume, VolumeStatus, short_id};
use crate::format::human_count;
use crate::i18n::{tr, tr_key};
use crate::ui::truncate_left;

const COLUMNS: [Column; 5] = [
    column(tr_key!("Volume"), Constraint::Fill(1)),
    column(tr_key!("Driver"), Constraint::Length(8)),
    column(tr_key!("Containers"), Constraint::Length(21)),
    right(tr_key!("Size"), Constraint::Length(10)),
    column(tr_key!("Status"), Constraint::Length(10)),
];

fn color(status: VolumeStatus) -> Color {
    match status {
        VolumeStatus::InUse => Color::Green,
        VolumeStatus::Stopped => Color::Yellow,
        VolumeStatus::Unused => Color::LightBlue,
    }
}

pub(super) fn render(
    frame: &mut Frame,
    table: Rect,
    details: Rect,
    block: Block,
    tab: &mut DockerTab,
) {
    let snapshot = tab.snapshot.as_ref();
    let volumes = snapshot.map_or(&[][..], |s| &s.volumes);
    let counts = VolumeStatus::ALL.map(|s| {
        let n = volumes.iter().filter(|v| v.status() == s).count();
        (s.label(), n, color(s))
    });
    let empty = match snapshot.and_then(|s| s.df_error.as_deref()) {
        Some(error) => Line::from(tr!("Cannot read volumes: {}", error)).red(),
        None => Line::from(tr!("No volumes.")).dim(),
    };
    let marked = tab.volumes.marked.clone();
    render_list(
        frame,
        table,
        block.title_bottom(counts_line(counts)),
        &mut tab.volumes,
        Listing {
            columns: &COLUMNS,
            len: volumes.len(),
            empty,
        },
        |range| {
            volumes[range]
                .iter()
                .map(|volume| {
                    let status = volume.status();
                    Row::new(vec![
                        Cell::from(mark(name_line(volume), marked.contains(&volume.name))),
                        Cell::from(volume.driver.clone()),
                        Cell::from(users_summary(&volume.containers)),
                        size_cell(volume.size),
                        Cell::from(status_span(status.label(), color(status))),
                    ])
                })
                .collect()
        },
    );
    render_details(
        frame,
        details,
        volumes.get(tab.volumes.selected).map(detail_lines),
    );
}

/// The name, shortened for anonymous volumes, whose names are 64 hex digits.
fn name_line(volume: &Volume) -> Line<'static> {
    if volume.is_anonymous() {
        Line::from(vec![
            Span::raw(short_id(&volume.name).to_owned()),
            Span::raw(tr!(" anonymous")).dim(),
        ])
    } else {
        Line::from(volume.name.clone())
    }
}

/// The deletion confirmation: unlike images, a volume's data cannot be
/// pulled again, so the dialog says so.
pub(super) fn confirm_lines(volume: &Volume, text_width: usize) -> Vec<Line<'static>> {
    let mut facts = vec![
        volume.driver.clone(),
        match volume.size {
            Some(bytes) => tr!("about {}", size_text(Some(bytes))),
            None => tr!("size unknown").to_owned(),
        },
    ];
    if !volume.labels.is_empty() {
        facts.push(volume.labels.clone());
    }
    let name = if volume.is_anonymous() {
        Line::from(vec![
            Span::raw(volume.label().to_owned()),
            Span::raw(tr!(" (anonymous)")).dim(),
        ])
    } else {
        Line::from(truncate_left(&volume.name, text_width))
    };
    vec![
        Line::from(tr!("Delete this volume and its data?")).bold(),
        Line::default(),
        name,
        Line::from(facts.join(" · ")).dim(),
        Line::default(),
        Line::from(tr!("The data is deleted for good: volumes have no trash."))
            .red()
            .bold(),
    ]
}

fn detail_lines(volume: &Volume) -> Vec<Line<'static>> {
    let status = volume.status();
    let size = match volume.size {
        Some(bytes) => vec![
            Span::raw(size_text(Some(bytes))).bold(),
            Span::raw(tr!(" (about {} bytes)", human_count(bytes))).dim(),
        ],
        None => vec![Span::raw(tr!("not measured by Docker for this driver")).dim()],
    };
    let mut lines = vec![
        field(
            tr!("Status"),
            vec![
                status_span(status.label(), color(status)).bold(),
                Span::raw(format!("  {}", volume.explanation())),
                Span::raw(if volume.removal_blocker().is_none() {
                    tr!("  Press d to delete it.")
                } else {
                    ""
                })
                .dim(),
            ],
        ),
        field(
            tr!("Name"),
            vec![
                Span::raw(volume.name.clone()),
                Span::raw(if volume.is_anonymous() {
                    tr!(" (anonymous)")
                } else {
                    ""
                })
                .dim(),
            ],
        ),
        field(tr!("Driver"), vec![Span::raw(volume.driver.clone())]),
        field(
            tr!("Mountpoint"),
            vec![Span::raw(volume.mountpoint.clone())],
        ),
        field(tr!("Size"), size),
        field(tr!("Containers"), vec![users_list(&volume.containers)]),
    ];
    if !volume.labels.is_empty() {
        lines.push(field(tr!("Labels"), vec![Span::raw(volume.labels.clone())]));
    }
    lines.push(Line::default());
    lines.push(
        Line::from(tr!(
            "Volume sizes come from `docker system df` and are rounded by Docker."
        ))
        .dim(),
    );
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::docker_view::tests::text;

    #[test]
    fn anonymous_names_are_shortened() {
        let anonymous = Volume {
            name: "dd0c566d2b51bd3dbd6037ebc11c9dcbb4160e5b0799c01017c4fc50f7d26a33".into(),
            ..Volume::default()
        };
        assert_eq!(text(&name_line(&anonymous)), "dd0c566d2b51 anonymous");
        let named = Volume {
            name: "appdata".into(),
            ..Volume::default()
        };
        assert_eq!(text(&name_line(&named)), "appdata");
    }

    #[test]
    fn confirmation_warns_that_data_is_lost() {
        let volume = Volume {
            name: "appdata".into(),
            driver: "local".into(),
            size: Some(15_000_000),
            labels: "com.docker.compose.project=shop".into(),
            ..Volume::default()
        };
        let lines: Vec<String> = confirm_lines(&volume, 70).iter().map(text).collect();
        assert_eq!(lines[0], "Delete this volume and its data?");
        assert_eq!(lines[2], "appdata");
        assert_eq!(
            lines[3],
            "local · about 15.0 MB · com.docker.compose.project=shop"
        );
        assert!(lines[5].contains("deleted for good"));
        assert_eq!(lines.len(), 6);

        let anonymous = Volume {
            name: "d".repeat(64),
            ..Volume::default()
        };
        let lines: Vec<String> = confirm_lines(&anonymous, 70).iter().map(text).collect();
        assert_eq!(lines[2], "dddddddddddd (anonymous)");
        assert!(lines[3].ends_with("size unknown"));
    }

    #[test]
    fn details_show_labels_and_unmeasured_sizes() {
        let volume = Volume {
            name: "remote".into(),
            driver: "nfs".into(),
            labels: "com.docker.compose.project=shop".into(),
            ..Volume::default()
        };
        let lines: Vec<String> = detail_lines(&volume).iter().map(text).collect();
        assert!(lines.iter().any(|l| l.contains("not measured by Docker")));
        assert!(
            lines
                .iter()
                .any(|l| l.contains("com.docker.compose.project=shop"))
        );
    }
}
