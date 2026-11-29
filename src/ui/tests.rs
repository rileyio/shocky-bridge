//! The tests page: actions that need a real VRChat or a real PiShock.

use ratatui::Frame;
use ratatui::layout::{Constraint, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Cell, Paragraph, Row, Table, TableState};

use crate::app::{App, LinkHealth, LinkState, TEST_VALUES, TestAction, TestTarget};
use crate::ui::{ACCENT, DIM, PISHOCK_YELLOW};

pub fn draw(frame: &mut Frame, area: Rect, app: &App) {
    let (table_area, recent_area) = super::tests_regions(area);

    let header = Row::new(vec!["", "action", "state", "note"])
        .style(Style::new().fg(DIM).add_modifier(Modifier::BOLD));

    let rows = TestAction::ALL.iter().map(|action| {
        let osc_ready = matches!(app.link, LinkState::Running(_));
        let osc_live = app.link_health() == LinkHealth::Live;
        let dry = app.config.safety.dry_run;

        let (state, attention) = match action {
            TestAction::Capture if app.capture.active => (
                format!("{} up {} down", app.capture.rises, app.capture.falls),
                false,
            ),
            TestAction::Capture if !osc_live => ("osc not live".to_owned(), true),
            TestAction::Capture => ("ready".to_owned(), false),
            TestAction::SendRandomnum if osc_ready => {
                (format!("{:.2}", TEST_VALUES[app.test_value]), false)
            }
            TestAction::SimulatePoke | TestAction::SendRandomnum | TestAction::ClearCooldown
                if !osc_ready =>
            {
                ("osc off".to_owned(), true)
            }
            TestAction::Beep | TestAction::Vibrate | TestAction::Shock if !app.armed => {
                ("not armed".to_owned(), true)
            }
            TestAction::Beep | TestAction::Vibrate | TestAction::Shock if dry => {
                ("dry run".to_owned(), true)
            }
            _ => ("ready".to_owned(), false),
        };

        let state_style = if *action == TestAction::Capture && app.capture.active {
            Style::new().fg(Color::Green)
        } else if attention {
            Style::new().fg(Color::Yellow)
        } else {
            Style::new()
        };

        let mark_colour = match action.target() {
            TestTarget::Osc => ACCENT,
            TestTarget::PiShock => PISHOCK_YELLOW,
        };

        Row::new(vec![
            Cell::from(Span::styled(
                action.target().icon(),
                Style::new().fg(mark_colour),
            )),
            Cell::from(action.label()),
            Cell::from(Span::styled(state, state_style)),
            Cell::from(action.note()),
        ])
    });

    let table = Table::new(
        rows,
        [
            Constraint::Length(2),
            Constraint::Length(22),
            Constraint::Length(16),
            Constraint::Min(20),
        ],
    )
    .header(header)
    .column_spacing(1)
    .row_highlight_style(Style::new().bg(Color::DarkGray))
    .highlight_symbol("> ")
    .block(
        Block::bordered()
            .title(" tests ")
            .title_bottom(Line::from(Span::styled(
                " T1.2 decides the trigger: a one-frame contact pulse must survive VRChat's OSC batching ",
                Style::new().fg(ACCENT),
            ))),
    );

    let mut state = TableState::default();
    state.select(Some(app.test_cursor.min(TestAction::ALL.len() - 1)));
    frame.render_stateful_widget(table, table_area, &mut state);

    let block = Block::bordered().title(" recent ");
    let inner = block.inner(recent_area);
    frame.render_widget(block, recent_area);
    frame.render_widget(
        Paragraph::new(crate::ui::recent_log(app, inner.height as usize)),
        inner,
    );
}
