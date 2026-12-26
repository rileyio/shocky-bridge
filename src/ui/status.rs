//! The status page: at-a-glance state, the live dashboard, the debug table and
//! the log.

use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Cell, Gauge, Paragraph, Row, Table, TableState, Wrap};

use crate::app::{App, LinkHealth, ShockHealth, ago};
use crate::pishock::Op;
use crate::ui::{ACCENT, DIM, PISHOCK_YELLOW};

/// The full scales the last-roll bars use. These are deliberately not the
/// configured band: the bar shows where a value sits in its whole range.
const INTENSITY_FULL: f64 = 100.0;
const DURATION_FULL: f64 = crate::config::MAX_DURATION_SECS as f64;
const COOLDOWN_FULL: f64 = 100.0;

pub fn draw(frame: &mut Frame, area: Rect, app: &App) {
    let debug = !app.log.verbose();
    let (summary, middle, log) = super::status_regions(area, debug);

    draw_summary(frame, summary, app);
    if debug {
        draw_params(frame, middle, app);
    } else {
        draw_live(frame, middle, app);
    }
    draw_log(frame, log, app);
}

fn draw_summary(frame: &mut Frame, area: Rect, app: &App) {
    let [left, right] =
        Layout::horizontal([Constraint::Percentage(55), Constraint::Percentage(45)]).areas(area);

    if app.capture.active {
        let width = match app.capture.last_width {
            Some(width) => format!("  ·  last {} ms", width.as_millis()),
            None => String::new(),
        };
        let elapsed = app
            .capture
            .started
            .map(|start| start.elapsed().as_secs())
            .unwrap_or(0);
        let gauge = Gauge::default()
            .block(Block::bordered().title(" capture "))
            .gauge_style(Style::new().fg(ACCENT))
            .ratio(0.0)
            .label(format!(
                "{elapsed}s  ·  {} up  {} down{width}",
                app.capture.rises, app.capture.falls
            ));
        frame.render_widget(gauge, left);
    } else {
        draw_last_roll(frame, left, app);
    }

    let lines = vec![
        kv("pokes", app.pokes.to_string()),
        kv("last poke", ago(app.last_poke)),
        kv("shocks", app.config.history.number_of_shocks.to_string()),
        kv(
            "osc",
            format!("rx {} tx {}", app.link_status.rx, app.link_status.tx),
        ),
    ];
    frame.render_widget(
        Paragraph::new(lines).block(Block::bordered().title(" counters ")),
        right,
    );
}

fn draw_last_roll(frame: &mut Frame, area: Rect, app: &App) {
    let mut block = Block::bordered().title(" last roll ");
    if let Some(roll) = app.last_roll
        && let Some(badge) = roll_badge(roll.op)
    {
        block = block.title(badge);
    }
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let Some(roll) = app.last_roll else {
        frame.render_widget(
            Paragraph::new(Span::styled(" no command yet ", Style::new().fg(DIM)))
                .alignment(Alignment::Center),
            inner,
        );
        return;
    };

    let bar_width = (inner.width as usize).saturating_sub(8).max(2);
    let live = app.live();
    let lines = vec![
        roll_bar(
            "↯",
            PISHOCK_YELLOW,
            roll.intensity as f64,
            "%",
            INTENSITY_FULL,
            bar_width,
            Some(Marks {
                lo: f64::from(live.band.0),
                hi: f64::from(live.band.1),
                cap: f64::from(live.cap),
            }),
        ),
        roll_bar(
            "⏱︎",
            ACCENT,
            roll.duration_secs as f64,
            "s",
            DURATION_FULL,
            bar_width,
            Some(Marks {
                lo: f64::from(live.duration.0),
                hi: f64::from(live.duration.1),
                cap: f64::from(live.duration_cap),
            }),
        ),
        roll_bar(
            "⟳",
            Color::Magenta,
            roll.cooldown_secs as f64,
            "s",
            COOLDOWN_FULL,
            bar_width,
            None,
        ),
        legend(),
    ];
    frame.render_widget(Paragraph::new(lines), inner);
}

/// Where a row may land, and where a safety cap ends it, on the same full
/// scale the bar draws (percent, or seconds for the duration row).
#[derive(Clone, Copy)]
struct Marks {
    lo: f64,
    hi: f64,
    cap: f64,
}

/// The badge centred in the panel's top border: what the last roll sent. The
/// brackets stay dim so the border still reads as a frame around the value.
fn roll_badge(op: Option<Op>) -> Option<Line<'static>> {
    let (symbol, word, colour) = match op? {
        Op::Shock => ("↯", "Shocked", PISHOCK_YELLOW),
        Op::Vibrate => ("≈", "Vibrated", Color::LightCyan),
        Op::Beep => ("*", "Beeped", Color::LightBlue),
    };
    Some(
        Line::from(vec![
            Span::styled("[ ", Style::new().fg(DIM)),
            Span::styled(format!("{symbol} {word}"), Style::new().fg(colour)),
            Span::styled(" ]", Style::new().fg(DIM)),
        ])
        .centered(),
    )
}

/// One row of the last-roll panel: a coloured symbol, a bar scaled to the full
/// range, and the value with its unit. A white line spans the band a roll may
/// use; red marks everything the safety cap has taken away.
fn roll_bar(
    symbol: &'static str,
    colour: Color,
    value: f64,
    unit: &'static str,
    full: f64,
    bar_width: usize,
    marks: Option<Marks>,
) -> Line<'static> {
    let label = format!("{value:>3.0} {unit}");
    let ratio = (value / full).clamp(0.0, 1.0);
    let filled = (ratio * bar_width as f64).round() as usize;
    let bounds = marks.map(|marks| {
        let at = |position: f64| (position / full * bar_width as f64).round() as usize;
        (at(marks.lo), at(marks.hi), at(marks.cap))
    });

    // Runs of one style become one span: a bar is mostly a few long stretches.
    let mut chunks: Vec<(Style, String)> = Vec::new();
    for index in 0..bar_width {
        let (character, style) = if index < filled {
            ('█', Style::new().fg(colour))
        } else if let Some((lo, hi, cap)) = bounds {
            if index >= cap {
                ('─', Style::new().fg(Color::Red))
            } else if index >= lo && index < hi {
                ('─', Style::new().fg(Color::White))
            } else {
                ('░', Style::new().fg(DIM))
            }
        } else {
            ('░', Style::new().fg(DIM))
        };
        match chunks.last_mut() {
            Some((last, text)) if *last == style => text.push(character),
            _ => chunks.push((style, character.to_string())),
        }
    }

    let mut spans = vec![Span::styled(format!("{symbol} "), Style::new().fg(colour))];
    spans.extend(
        chunks
            .into_iter()
            .map(|(style, text)| Span::styled(text, style)),
    );
    spans.push(Span::styled(format!(" {label}"), Style::new().fg(colour)));
    Line::from(spans)
}

/// What the marks mean, in the panel's spare row.
fn legend() -> Line<'static> {
    Line::from(vec![
        Span::styled(" ─", Style::new().fg(Color::White)),
        Span::styled(" may land   ", Style::new().fg(DIM)),
        Span::styled("─", Style::new().fg(Color::Red)),
        Span::styled(" capped", Style::new().fg(DIM)),
    ])
}

fn kv(key: &'static str, value: String) -> Line<'static> {
    Line::from(vec![
        Span::styled(format!("{key:<10}"), Style::new().fg(DIM)),
        Span::raw(value),
    ])
}

/// The default status page's live dashboard: three cards filling the band the
/// parameter table takes in debug live.
fn draw_live(frame: &mut Frame, area: Rect, app: &App) {
    let live = app.live();
    let [collar, activity, links] = Layout::horizontal([
        Constraint::Ratio(1, 3),
        Constraint::Ratio(1, 3),
        Constraint::Ratio(1, 3),
    ])
    .areas(area);

    card(
        frame,
        collar,
        " collar ",
        vec![
            field(
                "mode",
                Span::styled(app.mode_name(), Style::new().fg(ACCENT)),
            ),
            field(
                "power",
                if app.armed {
                    Span::styled(
                        "ARMED",
                        Style::new().fg(Color::Green).add_modifier(Modifier::BOLD),
                    )
                } else {
                    Span::styled("off", Style::new().fg(Color::Red))
                },
            ),
            field(
                "dry run",
                if app.config.safety.dry_run {
                    Span::styled("on", Style::new().fg(Color::Yellow))
                } else {
                    Span::styled("off", Style::new().fg(DIM))
                },
            ),
            field(
                "band",
                Span::styled(format!("{}–{} %", live.band.0, live.band.1), Style::new()),
            ),
            field(
                "cap",
                Span::styled(format!("{} %", live.cap), Style::new().fg(PISHOCK_YELLOW)),
            ),
        ],
    );

    let cooling = match live.cooldown_left {
        Some(left) => Span::styled(
            format!("{} s · {left}s left", live.cooldown),
            Style::new().fg(Color::Yellow),
        ),
        None => Span::styled(format!("{} s", live.cooldown), Style::new()),
    };
    let at_limit = live.rate.0 >= live.rate.1 as usize;
    card(
        frame,
        activity,
        " activity ",
        vec![
            field("pokes", Span::raw(app.pokes.to_string())),
            field(
                "last poke",
                Span::styled(ago(app.last_poke), Style::new().fg(DIM)),
            ),
            field(
                "shocks",
                Span::raw(app.config.history.number_of_shocks.to_string()),
            ),
            field("cooldown", cooling),
            field(
                "rate",
                Span::styled(
                    format!("{}/{} per min", live.rate.0, live.rate.1),
                    if at_limit {
                        Style::new().fg(Color::Red)
                    } else {
                        Style::new()
                    },
                ),
            ),
        ],
    );

    card(
        frame,
        links,
        " links · avatar ",
        vec![
            Line::from(vec![
                Span::styled(format!("{:<10}", "osc"), Style::new().fg(DIM)),
                link_span(app.link_health()),
                Span::styled(
                    format!(" · r{} t{}", app.link_status.rx, app.link_status.tx),
                    Style::new().fg(DIM),
                ),
            ]),
            field("pishock", shock_span(app.shock_health())),
            param_field(app, "onoroff", "onoroff", "active", "asleep"),
            param_field(app, "touch", "TouchPoint_0", "contact", "clear"),
            param_field(app, "codeon", "codeon", "app connected", "app offline"),
        ],
    );
}

/// A dashboard card: a titled frame around dim-keyed rows.
fn card(frame: &mut Frame, area: Rect, title: &str, rows: Vec<Line<'static>>) {
    frame.render_widget(
        Paragraph::new(rows).block(Block::bordered().title(title.to_string())),
        area,
    );
}

/// One card row: a dim key in a fixed column, then the value.
fn field(key: &'static str, value: Span<'static>) -> Line<'static> {
    Line::from(vec![
        Span::styled(format!("{key:<10}"), Style::new().fg(DIM)),
        value,
    ])
}

/// A card row for a bool the avatar reports. `None` stays a dash rather than
/// guessing: the parameter may simply not have arrived.
fn param_field(
    app: &App,
    key: &'static str,
    name: &str,
    yes: &'static str,
    no: &'static str,
) -> Line<'static> {
    let value = match app.param_bool(name) {
        Some(true) => Span::styled(yes, Style::new().fg(Color::Green)),
        Some(false) => Span::styled(no, Style::new().fg(DIM)),
        None => Span::styled("—", Style::new().fg(DIM)),
    };
    field(key, value)
}

fn link_span(health: LinkHealth) -> Span<'static> {
    let (label, colour) = match health {
        LinkHealth::Live => ("live", Color::Green),
        LinkHealth::Idle => ("idle", Color::Yellow),
        LinkHealth::Waiting => ("waiting", Color::Yellow),
        LinkHealth::Disabled => ("disabled", DIM),
        LinkHealth::Failed => ("failed", Color::Red),
    };
    Span::styled(label, Style::new().fg(colour))
}

fn shock_span(health: ShockHealth) -> Span<'static> {
    let (label, colour) = match health {
        ShockHealth::Online => ("online", Color::Green),
        ShockHealth::Unverified => ("unverified", Color::Yellow),
        ShockHealth::Connecting => ("connecting", Color::Yellow),
        ShockHealth::Off => ("off", DIM),
        ShockHealth::Failed => ("failed", Color::Red),
    };
    Span::styled(label, Style::new().fg(colour))
}

fn draw_params(frame: &mut Frame, area: Rect, app: &App) {
    let header = Row::new(vec!["parameter", "type", "direction", "value", "last seen"])
        .style(Style::new().fg(DIM).add_modifier(Modifier::BOLD));

    let rows = app.params.iter().map(|param| {
        let value = param
            .value
            .as_ref()
            .map(ToString::to_string)
            .unwrap_or_else(|| "-".into());
        let style = if param.value.is_some() {
            Style::new()
        } else {
            Style::new().fg(DIM)
        };
        let gloss = param
            .value
            .as_ref()
            .and_then(|value| crate::params::describe(param.spec.name, value));
        let value_cell = match gloss {
            Some(gloss) => Cell::from(Line::from(vec![
                Span::raw(value),
                Span::styled(format!(" ({gloss})"), Style::new().fg(DIM)),
            ])),
            None => Cell::from(value),
        };
        Row::new(vec![
            Cell::from(param.spec.name),
            Cell::from(param.spec.kind.label()),
            Cell::from(param.spec.dir.arrow()),
            value_cell,
            Cell::from(ago(param.changed_at)),
        ])
        .style(style)
    });

    let note = app
        .params
        .get(app.param_cursor)
        .map(|param| param.spec.note)
        .unwrap_or("");

    let table = Table::new(
        rows,
        [
            Constraint::Length(24),
            Constraint::Length(6),
            Constraint::Length(13),
            Constraint::Min(8),
            Constraint::Length(11),
        ],
    )
    .header(header)
    .column_spacing(1)
    .row_highlight_style(Style::new().bg(Color::DarkGray).fg(Color::White))
    .highlight_symbol("> ")
    .block(
        Block::bordered()
            .title(" debug live ")
            .title_bottom(Line::from(Span::styled(
                format!(" {note} "),
                Style::new().fg(ACCENT),
            ))),
    );

    let mut state = TableState::default();
    state.select(Some(
        app.param_cursor.min(app.params.len().saturating_sub(1)),
    ));
    frame.render_stateful_widget(table, area, &mut state);
}

fn draw_log(frame: &mut Frame, area: Rect, app: &App) {
    let mut title = String::from(" log ");
    if !app.log.verbose() {
        title.push_str("· errors only ");
    }
    if app.log.scroll() > 0 {
        title.push_str(&format!("· scrolled +{} (End) ", app.log.scroll()));
    }
    let block = Block::bordered().title(title);
    let inner = block.inner(area);
    frame.render_widget(block, area);

    if app.log.len() == 0 {
        frame.render_widget(
            Paragraph::new(Span::styled(" no events yet ", Style::new().fg(DIM))),
            inner,
        );
        return;
    }

    let lines = super::recent_log(app, inner.height as usize);
    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
}
