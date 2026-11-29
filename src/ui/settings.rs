//! The settings page: everything that is safe to change while the app runs.
//!
//! Edits go into `App::draft`; the live config only changes on Ctrl+S. Text
//! fields get a fixed-width shaded band and a blinking cursor, and value
//! fields get inline arrows so Enter can never silently toggle a setting.

use ratatui::Frame;
use ratatui::layout::{Constraint, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Cell, Paragraph, Row, Table, TableState};

use crate::app::{App, Editor, Field};
use crate::config::Severity;
use crate::ui::{ACCENT, DIM, INPUT_BG};

/// Visible width of a text input, including its cursor cell.
pub const TEXT_WIDTH: usize = 26;

pub fn draw(frame: &mut Frame, area: Rect, app: &App) {
    let (table_area, info_area) = super::settings_regions(area);

    draw_table(frame, table_area, app);
    draw_info(frame, info_area, app);
}

fn draw_table(frame: &mut Frame, area: Rect, app: &App) {
    // The glyph gets its own column: a one-cell mark in a fixed two-cell slot,
    // so every section name starts at the same place and the header sits over
    // the names rather than over the marks.
    let header = Row::new(vec!["", "section", "field", "value"])
        .style(Style::new().fg(DIM).add_modifier(Modifier::BOLD));

    let rows = Field::ALL.iter().map(|field| {
        let editing = app.editing.as_ref().filter(|editor| editor.field == *field);
        let value_editing = app
            .value_edit
            .as_ref()
            .is_some_and(|editor| editor.field == *field);
        let historical = field.is_historical();
        let value_line = if let Some(editor) = editing {
            Line::from(Span::styled(
                editor_display(app, editor),
                Style::new()
                    .fg(ACCENT)
                    .bg(INPUT_BG)
                    .add_modifier(Modifier::BOLD),
            ))
        } else if value_editing {
            value_with_arrows(*field, app)
        } else if historical {
            Line::from(Span::styled(
                field.value(&app.draft),
                Style::new().fg(DIM).add_modifier(Modifier::ITALIC),
            ))
        } else {
            Line::from(field.value(&app.draft))
        };
        // Clearer visible name; the config key rides along, faded, so an
        // existing config.toml still reads as itself.
        let (visible, original) = field.display_label();
        let label_style = if historical {
            Style::new().fg(DIM).add_modifier(Modifier::ITALIC)
        } else {
            Style::new()
        };
        let label = if original.is_empty() {
            Line::from(Span::styled(visible, label_style))
        } else {
            Line::from(vec![
                Span::styled(visible, label_style),
                Span::styled(format!(" ({original})"), Style::new().fg(DIM)),
            ])
        };
        let section_style = if historical {
            Style::new().fg(DIM).add_modifier(Modifier::ITALIC)
        } else {
            Style::new()
        };
        let row = Row::new(vec![
            Cell::from(Span::styled(field.section().icon(), section_style)),
            Cell::from(Span::styled(field.section().name(), section_style)),
            Cell::from(label),
            Cell::from(value_line),
        ]);

        if *field == Field::Name && app.draft.account.name != crate::config::DEFAULT_NAME {
            row.style(Style::new().fg(Color::Yellow).add_modifier(Modifier::BOLD))
        } else {
            row
        }
    });

    // The selection background would paint over the text field's own shaded
    // band. While a text edit is open, the band and cursor mark the row.
    let highlight = if app.editing.is_some() {
        Style::new()
    } else {
        Style::new().bg(Color::DarkGray)
    };

    let table = Table::new(
        rows,
        [
            Constraint::Length(2),
            Constraint::Length(12),
            Constraint::Length(24),
            Constraint::Min(TEXT_WIDTH as u16),
        ],
    )
    .header(header)
    .column_spacing(1)
    .row_highlight_style(highlight)
    .highlight_symbol("> ")
    .block(
        Block::bordered().title(" settings ").title_bottom(Line::from(
            Span::styled(
                " # historical rows record the last session; the collar's menu owns the live values ",
                Style::new().fg(ACCENT),
            ),
        )),
    );

    let mut state = TableState::default();
    state.select(Some(app.cursor.min(Field::ALL.len() - 1)));
    *state.offset_mut() = super::table_offset(app.cursor, area);
    frame.render_stateful_widget(table, area, &mut state);
}

/// A text field as a fixed-width shaded band. The tail is shown for long
/// values, and the cursor blinks on the app's own frame clock.
fn editor_display(app: &App, editor: &Editor) -> String {
    let content = if editor.field.is_secret() && !editor.replacement {
        masked_for_edit(&editor.original)
    } else {
        editor.buffer.clone()
    };
    let shown = tail(&content, TEXT_WIDTH.saturating_sub(1));
    let cursor = if app.frame % 2 == 0 { "▏" } else { " " };
    let used = shown.chars().count() + 1;
    format!(
        "{shown}{}{cursor}",
        " ".repeat(TEXT_WIDTH.saturating_sub(used))
    )
}

/// All but the last four characters hidden while a saved secret is being
/// edited, so a screenshare never exposes the stored key.
fn masked_for_edit(value: &str) -> String {
    let chars: Vec<char> = value.chars().collect();
    if chars.len() <= 4 {
        return "*".repeat(chars.len());
    }
    let stars = "*".repeat(chars.len() - 4);
    let tail: String = chars[chars.len() - 4..].iter().collect();
    format!("{stars}{tail}")
}

fn tail(value: &str, width: usize) -> String {
    let count = value.chars().count();
    if count <= width {
        return value.to_owned();
    }
    value.chars().skip(count - width).collect()
}

/// `‹ value ›`, with a bound arrow dimmed when another press would be a
/// no-op. Bools and choices always have both directions available.
fn value_with_arrows(field: Field, app: &App) -> Line<'static> {
    let (left_active, right_active) = match field.bounds() {
        Some((min, max)) => {
            let value = field.number(&app.draft).unwrap_or(min);
            (value > min, value < max)
        }
        None => (true, true),
    };
    let arrow = |active: bool| {
        if active {
            Style::new().fg(ACCENT)
        } else {
            Style::new().fg(DIM)
        }
    };

    Line::from(vec![
        Span::styled("‹ ", arrow(left_active)),
        Span::styled(
            field.value(&app.draft),
            Style::new().fg(ACCENT).add_modifier(Modifier::BOLD),
        ),
        Span::styled(" ›", arrow(right_active)),
    ])
}

fn draw_info(frame: &mut Frame, area: Rect, app: &App) {
    let block = Block::bordered().title(" config ");
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let mut lines = vec![
        Line::from(vec![
            field("path"),
            Span::raw(app.config_path.display().to_string()),
        ]),
        Line::from(vec![
            field("account"),
            Span::raw("enter edits a text field; ctrl+s applies and saves"),
        ]),
    ];

    for problem in app.draft.validate().into_iter().take(3) {
        let colour = match problem.severity {
            Severity::Warn => Color::Yellow,
            Severity::Error => Color::Red,
        };
        lines.push(Line::from(vec![
            Span::styled(format!("{:<5} ", problem.label()), Style::new().fg(colour)),
            Span::styled(problem.message, Style::new().fg(colour)),
        ]));
    }

    if lines.len() == 2 {
        lines.push(Line::from(Span::styled(
            "no problems",
            Style::new().fg(Color::Green),
        )));
    }

    if let Some(editor) = &app.editing {
        let (visible, original) = editor.field.display_label();
        let label = if original.is_empty() {
            visible
        } else {
            format!("{visible} ({original})")
        };
        let secret_note = if editor.field.is_secret() && !editor.replacement {
            " — masked; first key starts a new value"
        } else {
            ""
        };
        lines.push(Line::from(vec![
            field("editing"),
            Span::styled(
                format!("{label} — enter applies, esc cancels{secret_note}"),
                Style::new().fg(Color::Yellow),
            ),
        ]));
    } else if let Some(editor) = &app.value_edit {
        lines.push(Line::from(vec![
            field("editing"),
            Span::styled(
                format!(
                    "{} — left/right change, enter applies, esc cancels",
                    editor.field.label()
                ),
                Style::new().fg(Color::Yellow),
            ),
        ]));
    } else {
        lines.push(Line::from(vec![
            field("hint"),
            Span::styled(
                "p, or the Status switch, arms the bridge; dry_run keeps commands off the wire",
                Style::new().fg(ACCENT),
            ),
        ]));
    }

    frame.render_widget(Paragraph::new(lines), inner);
}

fn field(label: &'static str) -> Span<'static> {
    Span::styled(format!("{label:<8}"), Style::new().fg(DIM))
}
