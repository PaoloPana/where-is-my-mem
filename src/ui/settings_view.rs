//! The settings dialog, over either tab.

use std::path::Path;

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Stylize;
use ratatui::text::{Line, Span};

use super::{
    dialog_text_origin, dialog_text_width, key_hint, pad_right, render_question, truncate_left,
};
use crate::app::{SettingRow, SettingsDialog};
use crate::i18n::tr;
use crate::settings::DeleteMethod;

/// Width of the setting names, so the values line up.
const LABEL_WIDTH: usize = 16;

/// Line of the dialog where the first setting is drawn.
const FIRST_ROW_LINE: usize = 0;

pub(super) fn render(frame: &mut Frame, dialog: &mut SettingsDialog, path: Option<&Path>) {
    let text_width = dialog_text_width(frame.area());
    let lines = dialog_lines(dialog, path, text_width);
    let area = render_question(
        frame,
        tr!("Settings"),
        lines,
        &mut dialog.question,
        tr!("Save"),
    );
    // Record where each setting's row is, for clicks.
    let (x, y) = dialog_text_origin(area);
    dialog.option_rows = (0..SettingRow::ALL.len())
        .map(|i| {
            let row = y + (FIRST_ROW_LINE + i) as u16;
            (Rect::new(x, row, area.width.saturating_sub(4), 1), i)
        })
        .collect();
}

fn dialog_lines(
    dialog: &SettingsDialog,
    path: Option<&Path>,
    text_width: usize,
) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    for (index, row) in SettingRow::ALL.into_iter().enumerate() {
        let value = row.value(&dialog.draft);
        let line = Line::from(format!(
            " {} {} ◂ {value} ▸ ",
            index + 1,
            pad_right(row.label(), LABEL_WIDTH)
        ));
        lines.push(if index == dialog.cursor {
            line.reversed()
        } else {
            line
        });
    }
    lines.push(Line::default());
    let row = SettingRow::ALL[dialog.cursor];
    let help = Line::from(row.help(&dialog.draft));
    lines.push(
        if row == SettingRow::Delete && dialog.draft.delete == DeleteMethod::Permanent {
            help.red().bold()
        } else {
            help.dim()
        },
    );
    lines.push(Line::default());
    let saved_to = match path {
        Some(path) => tr!("Saved to {}", path.display()),
        None => tr!("No configuration folder: settings last until you quit").to_owned(),
    };
    lines.push(Line::from(truncate_left(&saved_to, text_width)).dim());
    lines.push(Line::default());
    lines.push(Line::from(vec![
        key_hint("↑↓"),
        Span::raw(tr!(" setting  ")),
        key_hint("←→/space"),
        Span::raw(tr!(" change  ")),
        key_hint("esc"),
        Span::raw(tr!(" cancel")),
    ]));
    lines
}
