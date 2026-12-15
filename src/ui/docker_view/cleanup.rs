//! The bulk cleanup dialog and its progress.

use ratatui::style::Stylize;
use ratatui::text::{Line, Span};

use super::size_text;
use crate::app::{CleanupDialog, CleanupJob};
use crate::docker::{CleanupOption, Selection};
use crate::i18n::tr;
use crate::ui::{key_hint, pad_right, spinner};

/// Width of the option labels, so the counts line up.
const LABEL_WIDTH: usize = 32;

/// Line of the dialog where the first option is drawn.
pub(super) const FIRST_OPTION_LINE: usize = 2;

/// The dialog's lines. `counts` gives, for each option in order, how many
/// entries and bytes it would remove with the other options as ticked.
pub(super) fn dialog_lines(
    dialog: &CleanupDialog,
    counts: [(usize, u64); 3],
) -> Vec<Line<'static>> {
    let mut lines = vec![
        Line::from(tr!("Choose what to remove:")).bold(),
        Line::default(),
    ];
    for (index, (option, (count, size))) in CleanupOption::ALL.into_iter().zip(counts).enumerate() {
        let ticked = dialog.selection.get(option);
        let what = if count == 0 {
            Span::raw(tr!("nothing")).dim()
        } else {
            Span::raw(format!("{count} · {}", size_text(Some(size))))
        };
        let line = Line::from(vec![
            Span::raw(format!(
                " [{}] {}  {}",
                if ticked { "x" } else { " " },
                index + 1,
                pad_right(option.label(), LABEL_WIDTH)
            )),
            what,
            Span::raw(" "),
        ]);
        lines.push(if index == dialog.cursor {
            line.reversed()
        } else {
            line
        });
    }
    lines.push(Line::default());
    lines.extend(notes(dialog.selection));
    if let Some(notice) = dialog.notice {
        lines.push(Line::from(notice).red());
    }
    lines.extend([
        Line::default(),
        Line::from(vec![
            key_hint("↑↓"),
            Span::raw(tr!(" option  ")),
            key_hint("space"),
            Span::raw(tr!(" tick  ")),
            key_hint("esc"),
            Span::raw(tr!(" cancel")),
        ]),
    ]);
    lines
}

/// What the ticked options imply beyond the counts.
fn notes(selection: Selection) -> Vec<Line<'static>> {
    let mut notes = Vec::new();
    if selection.containers {
        notes.push(
            Line::from(tr!(
                "Counts include what removing the stopped containers frees."
            ))
            .dim(),
        );
    }
    if selection.images {
        notes.push(Line::from(tr!("Image sizes include layers shared with other images.")).dim());
    }
    if selection.volumes {
        notes.push(
            Line::from(tr!("The volumes' data is deleted for good."))
                .red()
                .bold(),
        );
    }
    if notes.is_empty() {
        notes.push(Line::from(tr!("Nothing is ticked yet.")).dim());
    }
    notes
}

pub(super) fn progress_lines(job: &CleanupJob) -> Vec<Line<'static>> {
    vec![
        Line::from(tr!(
            "{} {}… {} of {}",
            spinner(job.started.elapsed()),
            job.action,
            job.done(),
            job.total
        ))
        .bold(),
        Line::default(),
        Line::from(tr!(
            "Docker refuses whatever got used again meanwhile; the rest goes on."
        ))
        .dim(),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::docker_view::tests::text;

    #[test]
    fn rows_show_ticks_and_counts() {
        let dialog = CleanupDialog {
            selection: Selection {
                images: true,
                containers: false,
                volumes: true,
            },
            cursor: 1,
            ..CleanupDialog::default()
        };
        let lines: Vec<String> = dialog_lines(&dialog, [(3, 31_600_000), (0, 0), (2, 18_000_000)])
            .iter()
            .map(text)
            .collect();
        assert_eq!(lines[0], "Choose what to remove:");
        assert_eq!(
            lines[2],
            format!(" [x] 1  {:<32}3 · 31.6 MB ", "All unused images")
        );
        assert_eq!(
            lines[3],
            format!(" [ ] 2  {:<32}nothing ", "All stopped containers")
        );
        assert_eq!(
            lines[4],
            format!(
                " [x] 3  {:<32}2 · 18.0 MB ",
                "All volumes no container uses"
            )
        );
        assert!(
            lines
                .iter()
                .any(|l| l == "The volumes' data is deleted for good.")
        );
        assert!(!lines.iter().any(|l| l.contains("stopped containers frees")));
        assert!(lines.last().unwrap().contains("tick"));
        assert!(lines[FIRST_OPTION_LINE].starts_with(" [x] 1"));
    }

    #[test]
    fn notes_follow_the_selection() {
        let texts = |selection| notes(selection).iter().map(text).collect::<Vec<_>>();
        assert_eq!(texts(Selection::default()), ["Nothing is ticked yet."]);
        let containers = Selection {
            containers: true,
            ..Selection::default()
        };
        assert_eq!(
            texts(containers),
            ["Counts include what removing the stopped containers frees."]
        );
    }

    #[test]
    fn notices_are_shown() {
        let dialog = CleanupDialog {
            notice: Some("Tick at least one option first."),
            ..CleanupDialog::default()
        };
        let lines: Vec<String> = dialog_lines(&dialog, [(0, 0); 3])
            .iter()
            .map(text)
            .collect();
        assert!(lines.iter().any(|l| l == "Tick at least one option first."));
    }
}
