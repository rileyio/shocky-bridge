//! Terminal drawing.

pub mod settings;
pub mod status;
pub mod tests;

use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Clear, Paragraph};

use crate::app::{App, Banner, BannerTone, Level, LinkHealth, Page, ShockHealth};

pub const ACCENT: Color = Color::Cyan;
pub const DIM: Color = Color::DarkGray;
/// The collar's own colour: the PiShock lightning and its test rows.
pub const PISHOCK_YELLOW: Color = Color::Yellow;
/// Fixed-width text fields get a shaded band, so an empty value still reads as
/// an input rather than a gap.
pub const INPUT_BG: Color = Color::Indexed(236);

/// Shown while armed, with a bright pulse travelling along it.
pub const WEAVE: &str = "⇝˖ ࣪⌁⋆.˚˗ˏˋ⚡︎ˎˊ˗˚.⋆⌁ ࣪˖⇜";

/// Shown while disarmed: the same weave, frozen, with a pause glyph where the
/// bolt sits. Same grapheme count as [`WEAVE`], so the band's width — and the
/// power switch's collision check — do not move.
pub const WEAVE_PAUSED: &str = "⇝˖ ࣪⌁⋆.˚˗ˏˋ⏸ˎˊ˗˚.⋆⌁ ࣪˖⇜";

/// The power switch's plate, in cells. Wide enough for `⏻ OFF` plus a border.
pub const SWITCH_WIDTH: u16 = 11;

/// True when a mouse coordinate lies inside `rect`.
pub fn hit(rect: Rect, x: u16, y: u16) -> bool {
    x >= rect.x
        && x < rect.x.saturating_add(rect.width)
        && y >= rect.y
        && y < rect.y.saturating_add(rect.height)
}

/// The clickable page tabs in the footer, in drawing order.
pub fn tab_rects(area: Rect) -> Vec<(Page, Rect)> {
    let mut x = area.x;
    let mut out = Vec::new();
    for (index, page) in Page::ALL.iter().enumerate() {
        let width = format!(" {} {} ", index + 1, page.title()).chars().count() as u16;
        out.push((
            *page,
            Rect {
                x,
                y: area.y,
                width,
                height: 1,
            },
        ));
        x = x.saturating_add(width + 1);
    }
    out
}

/// The rows of a bordered table (inside the frame, below the header row).
pub fn table_body(area: Rect) -> Rect {
    Rect {
        x: area.x.saturating_add(1),
        y: area.y.saturating_add(2),
        width: area.width.saturating_sub(2),
        height: area.height.saturating_sub(3),
    }
}

/// Scroll offset that keeps `cursor` visible in a bordered table.
pub fn table_offset(cursor: usize, area: Rect) -> usize {
    let visible = area.height.saturating_sub(3) as usize;
    if visible == 0 || cursor < visible {
        0
    } else {
        cursor + 1 - visible
    }
}

/// The four horizontal bands of the screen. `banners` is how many notices the
/// header is currently showing, because the header grows to hold them.
pub fn frame_regions(area: Rect, banners: usize) -> (Rect, Rect, Rect, Rect) {
    let shown = banners.min(3) as u16;
    let more = u16::from(banners > 3);
    let header = 3 + shown + more;
    let [header, weave, body, footer] = Layout::vertical([
        Constraint::Length(header),
        Constraint::Length(3),
        Constraint::Min(0),
        Constraint::Length(1),
    ])
    .areas(area);
    (header, weave, body, footer)
}

/// The status page's three bands. In the default state the middle band is the
/// dashboard and takes a fixed height, so the log keeps the rest; in debug live
/// it is the parameter table, which wants to grow.
pub fn status_regions(area: Rect, debug: bool) -> (Rect, Rect, Rect) {
    let (middle, log) = if debug {
        (Constraint::Min(8), Constraint::Percentage(35))
    } else {
        (Constraint::Length(8), Constraint::Min(6))
    };
    let [summary, middle, log] = Layout::vertical([Constraint::Length(6), middle, log]).areas(area);
    (summary, middle, log)
}

/// Where the power switch sits: the right end of the weave band. `None` when
/// the terminal is too narrow for the plate and the weave to stand apart, which
/// keeps the two from colliding on small screens.
pub fn power_switch_rect(area: Rect, banners: usize) -> Option<Rect> {
    let (_, weave_area, _, _) = frame_regions(area, banners);
    power_switch_in(weave_area)
}

fn power_switch_in(weave_area: Rect) -> Option<Rect> {
    if weave_area.width < 80 || weave_area.height < 3 {
        return None;
    }
    let (_, weave_width) = weave(WEAVE, 0);
    let x = weave_area.x + weave_area.width.saturating_sub(SWITCH_WIDTH + 1);
    let weave_left = weave_area.x + weave_area.width.saturating_sub(weave_width) / 2;
    if x < weave_left + weave_width + 2 {
        return None;
    }
    Some(Rect {
        x,
        y: weave_area.y,
        width: SWITCH_WIDTH,
        height: 3,
    })
}

pub fn settings_regions(area: Rect) -> (Rect, Rect) {
    let [table, info] = Layout::vertical([Constraint::Min(10), Constraint::Length(8)]).areas(area);
    (table, info)
}

pub fn tests_regions(area: Rect) -> (Rect, Rect) {
    let [table, recent] = Layout::vertical([Constraint::Min(8), Constraint::Length(6)]).areas(area);
    (table, recent)
}

pub fn draw(frame: &mut Frame, app: &App) {
    let banners = app.banners();
    let (header, weave_area, body, footer) = frame_regions(frame.area(), banners.len());

    draw_header(frame, header, app, &banners);
    draw_weave(frame, weave_area, app);
    draw_power_switch(frame, weave_area, app);

    match app.page {
        Page::Status => status::draw(frame, body, app),
        Page::Settings => settings::draw(frame, body, app),
        Page::Tests => tests::draw(frame, body, app),
    }

    draw_footer(frame, footer, app);
    draw_quit_prompt(frame, app);
    draw_leave_prompt(frame, app);
}

fn draw_header(frame: &mut Frame, area: Rect, app: &App, banners: &[Banner]) {
    let block = Block::bordered()
        .title(Line::from(vec![
            Span::styled(
                " SHOCKY ",
                Style::new().fg(ACCENT).add_modifier(Modifier::BOLD),
            ),
            Span::styled("bridge", Style::new().fg(DIM)),
        ]))
        .title_alignment(Alignment::Left);

    let inner = block.inner(area);
    frame.render_widget(block, area);

    if inner.height == 0 {
        return;
    }

    frame.render_widget(
        Paragraph::new(status_line(app)),
        Rect { height: 1, ..inner },
    );

    if banners.is_empty() {
        return;
    }

    let (page, pages) = page_of(banners.len(), app.banner_page);
    let visible: Vec<&Banner> = banners.iter().skip(page * 3).take(3).collect();
    let width = inner.width as usize;

    for (index, banner) in visible.iter().enumerate() {
        let (foreground, background) = match banner.tone {
            BannerTone::Warn => (Color::Black, Color::Yellow),
            BannerTone::Info => (Color::White, Color::Blue),
        };

        let mut text = format!(" {} ", banner.text);
        if text.chars().count() > width {
            text = text.chars().take(width.saturating_sub(1)).collect();
            text.push('…');
        }
        let padded = format!("{text:<width$}");

        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                padded,
                Style::new().fg(foreground).bg(background),
            ))),
            Rect {
                y: inner.y + 1 + index as u16,
                height: 1,
                ..inner
            },
        );
    }

    if banners.len() > 3 {
        let row = Rect {
            y: inner.y + 1 + visible.len() as u16,
            height: 1,
            ..inner
        };
        let label = format!(
            " … {} more — [ ] for page {}/{} ",
            banners.len() - visible.len(),
            page + 1,
            pages
        );
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                label,
                Style::new().fg(Color::Yellow),
            ))),
            row,
        );
    }
}

fn status_line(app: &App) -> Line<'static> {
    let armed = app.armed;
    let game = if armed {
        Span::styled(
            " ARMED ",
            Style::new()
                .fg(Color::Black)
                .bg(Color::Green)
                .add_modifier(Modifier::BOLD),
        )
    } else {
        Span::styled(
            " NOT ARMED ",
            Style::new().fg(Color::Yellow).add_modifier(Modifier::BOLD),
        )
    };

    let dry = if app.config.safety.dry_run {
        Span::styled(" DRY RUN ", Style::new().fg(Color::Black).bg(Color::Yellow))
    } else {
        Span::styled(" LIVE ", Style::new().fg(Color::Black).bg(Color::Red))
    };

    let (health, health_colour) = match app.link_health() {
        LinkHealth::Live => ("live", Color::Green),
        LinkHealth::Idle => ("idle", Color::Yellow),
        LinkHealth::Waiting => ("waiting", Color::Yellow),
        LinkHealth::Disabled => ("disabled", DIM),
        LinkHealth::Failed => ("failed", Color::Red),
    };

    let (shock, shock_colour) = match app.shock_health() {
        ShockHealth::Online => ("online", Color::Green),
        ShockHealth::Unverified => ("unverified", Color::Yellow),
        ShockHealth::Connecting => ("connecting", Color::Yellow),
        ShockHealth::Off => ("off", DIM),
        ShockHealth::Failed => ("failed", Color::Red),
    };

    let sep = Span::styled("  |  ", Style::new().fg(DIM));

    Line::from(vec![
        game,
        Span::raw("  "),
        Span::styled("osc ", Style::new().fg(DIM)),
        Span::styled(health, Style::new().fg(health_colour)),
        sep.clone(),
        Span::styled("pishock ", Style::new().fg(DIM)),
        Span::styled(shock, Style::new().fg(shock_colour)),
        sep.clone(),
        Span::styled("mode ", Style::new().fg(DIM)),
        Span::styled(app.mode_name(), Style::new().fg(ACCENT)),
        sep,
        dry,
    ])
}

fn page_of(count: usize, requested: usize) -> (usize, usize) {
    let pages = count.div_ceil(3).max(1);
    (requested.min(pages - 1), pages)
}

fn draw_weave(frame: &mut Frame, area: Rect, app: &App) {
    // Disarmed the band is frozen and holds a pause glyph: no pulse, so the
    // frame counter is not consulted.
    let (spans, width) = if app.armed {
        weave(WEAVE, app.frame)
    } else {
        weave(WEAVE_PAUSED, 0)
    };
    if width == 0 || area.width == 0 || area.height == 0 {
        return;
    }

    let spans: Vec<Span> = if app.armed {
        spans
    } else {
        spans
            .into_iter()
            .map(|span| Span::styled(span.content.to_string(), Style::new().fg(DIM)))
            .collect()
    };

    let width = width.min(area.width);
    let rect = Rect {
        x: area.x + (area.width - width) / 2,
        y: area.y + area.height / 2,
        width,
        height: 1,
    };
    frame.render_widget(Paragraph::new(Line::from(spans)), rect);
}

/// Combining marks must stay attached to their base character when a line is
/// split into styled spans, or they render as stray dots.
fn is_combining(character: char) -> bool {
    matches!(
        character as u32,
        0x0300..=0x036F
            | 0x0483..=0x0489
            | 0x0591..=0x05BD
            | 0x08D3..=0x08FF
            | 0x1AB0..=0x1AFF
            | 0x20D0..=0x20F0
            | 0xFE00..=0xFE0F
            | 0xFE20..=0xFE2F
    )
}

fn clusters(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for character in text.chars() {
        match out.last_mut() {
            Some(last) if is_combining(character) => last.push(character),
            _ => out.push(character.to_string()),
        }
    }
    out
}

/// The bridge's power switch, drawn as a plate at the right end of the weave
/// band. Green and `ON` while armed, red and `OFF` while not.
fn draw_power_switch(frame: &mut Frame, area: Rect, app: &App) {
    let Some(rect) = power_switch_in(area) else {
        return;
    };

    let (edge, word, label) = if app.armed {
        (Color::Green, Color::Green, "ON")
    } else {
        (Color::Red, Color::Yellow, "OFF")
    };

    let inner = format!(
        "{:^width$}",
        format!("⏻ {label}"),
        width = (SWITCH_WIDTH - 2) as usize
    );
    let lines = vec![
        Line::from(Span::styled(
            format!("┌{}┐", "─".repeat((SWITCH_WIDTH - 2) as usize)),
            Style::new().fg(edge),
        )),
        Line::from(vec![
            Span::styled("│", Style::new().fg(edge)),
            Span::styled(inner, Style::new().fg(word).add_modifier(Modifier::BOLD)),
            Span::styled("│", Style::new().fg(edge)),
        ]),
        Line::from(Span::styled(
            format!("└{}┘", "─".repeat((SWITCH_WIDTH - 2) as usize)),
            Style::new().fg(edge),
        )),
    ];
    frame.render_widget(Paragraph::new(lines), rect);
}

/// The armed weave with a bright pulse at `frame`. Returns the spans and the
/// number of cells they occupy.
pub fn weave(pattern: &str, frame: u64) -> (Vec<Span<'static>>, u16) {
    let parts = clusters(pattern);
    if parts.is_empty() {
        return (Vec::new(), 0);
    }

    let length = parts.len();
    let head = (frame as usize) % length;
    let spans = parts
        .into_iter()
        .enumerate()
        .map(|(index, part)| {
            let distance = (index + length - head) % length;
            let style = match distance {
                0..=1 => Style::new().fg(Color::Yellow).add_modifier(Modifier::BOLD),
                2..=4 => Style::new().fg(Color::Yellow),
                _ => Style::new().fg(DIM),
            };
            Span::styled(part, style)
        })
        .collect();

    (spans, length as u16)
}

fn draw_footer(frame: &mut Frame, area: ratatui::layout::Rect, app: &App) {
    let mut spans = Vec::new();

    for (index, page) in Page::ALL.iter().enumerate() {
        let selected = *page == app.page;
        let style = if selected {
            Style::new().fg(Color::Black).bg(ACCENT)
        } else {
            Style::new().fg(DIM)
        };
        spans.push(Span::styled(
            format!(" {} {} ", index + 1, page.title()),
            style,
        ));
        spans.push(Span::raw(" "));
    }

    let hint = match app.page {
        Page::Status if app.log.verbose() => "v debug  PgUp/PgDn log  p power  tab pages  q quit",
        Page::Status => "j/k params  v log  PgUp/PgDn log  p power  tab pages  q quit",
        Page::Settings => {
            "j/k move  enter edit  arrows change in editor  ctrl+s save  R reconnect  q quit"
        }
        Page::Tests => "j/k pick  enter run  <> adjust  tab pages  q quit",
    };
    spans.push(Span::styled(hint, Style::new().fg(DIM)));

    if app.is_dirty() {
        spans.push(Span::styled("  * unsaved", Style::new().fg(Color::Yellow)));
    }
    if let Some(at) = app.saved_at
        && at.elapsed().as_secs() < 3
    {
        spans.push(Span::styled("  saved", Style::new().fg(Color::Green)));
    }

    frame.render_widget(Paragraph::new(Line::from(spans)), area);
}

fn draw_quit_prompt(frame: &mut Frame, app: &App) {
    let Some(changed) = &app.quit_prompt else {
        return;
    };
    let dirty = !changed.is_empty();

    let width = 78.min(frame.area().width.saturating_sub(4)).max(24);
    let height = if dirty {
        (changed.len() as u16 + 4).min(frame.area().height.saturating_sub(2))
    } else {
        4.min(frame.area().height)
    };
    let area = centered(frame.area(), width, height);
    frame.render_widget(Clear, area);

    let mut lines: Vec<Line> = Vec::new();
    if dirty {
        for text in changed.iter().take(height.saturating_sub(4) as usize) {
            lines.push(Line::from(Span::raw(format!(" {text}"))));
        }
        lines.push(Line::from(""));
        lines.push(Line::from(vec![
            Span::styled(" ctrl+s ", Style::new().fg(Color::Black).bg(Color::Green)),
            Span::raw(" save and quit   "),
            Span::styled(" d ", Style::new().fg(Color::Black).bg(Color::Red)),
            Span::raw(" discard and quit   "),
            Span::styled(" esc ", Style::new().fg(Color::Black).bg(Color::Gray)),
            Span::raw(" keep editing"),
        ]));
    } else {
        lines.push(Line::from(Span::raw(
            " Close the bridge? Nothing is unsaved.",
        )));
        lines.push(Line::from(vec![
            Span::styled(" enter ", Style::new().fg(Color::Black).bg(Color::Green)),
            Span::raw(" or "),
            Span::styled(" q ", Style::new().fg(Color::Black).bg(Color::Green)),
            Span::raw(" to close    "),
            Span::styled(" esc ", Style::new().fg(Color::Black).bg(Color::Gray)),
            Span::raw(" to stay"),
        ]));
    }

    let block = Block::bordered()
        .title(if dirty {
            " unsaved changes "
        } else {
            " close? "
        })
        .title_alignment(Alignment::Center)
        .border_style(Style::new().fg(Color::Yellow));
    frame.render_widget(Paragraph::new(lines).block(block), area);
}

fn draw_leave_prompt(frame: &mut Frame, app: &App) {
    let Some(target) = app.leave_prompt else {
        return;
    };

    let width = 76.min(frame.area().width.saturating_sub(4)).max(24);
    let height = 7.min(frame.area().height);
    let area = centered(frame.area(), width, height);
    frame.render_widget(Clear, area);

    let lines = vec![
        Line::from(Span::raw(" Settings has changes that are not live yet.")),
        Line::from(Span::raw("")),
        Line::from(vec![
            Span::styled(" ctrl+s ", Style::new().fg(Color::Black).bg(Color::Green)),
            Span::raw(format!(" save and go to {}   ", target.title())),
            Span::styled(" d ", Style::new().fg(Color::Black).bg(Color::Red)),
            Span::raw(" discard and go   "),
            Span::styled(" esc ", Style::new().fg(Color::Black).bg(Color::Gray)),
            Span::raw(" stay"),
        ]),
    ];

    let block = Block::bordered()
        .title(" unsaved settings ")
        .title_alignment(Alignment::Center)
        .border_style(Style::new().fg(Color::Yellow));
    frame.render_widget(Paragraph::new(lines).block(block), area);
}

fn centered(area: Rect, width: u16, height: u16) -> Rect {
    let width = width.min(area.width);
    let height = height.min(area.height);
    Rect {
        x: area.x + (area.width - width) / 2,
        y: area.y + (area.height - height) / 2,
        width,
        height,
    }
}

/// `  4s ago`, ` 59s ago`, `  2m ago`, `  3h ago` — always eight characters, so
/// nothing after it moves as the number grows.
pub fn age_ago(seconds: u64) -> String {
    let (value, unit) = match seconds {
        0..=59 => (seconds, 's'),
        60..=3_599 => (seconds / 60, 'm'),
        3_600..=86_399 => (seconds / 3_600, 'h'),
        _ => ((seconds / 86_400).min(999), 'd'),
    };
    format!("{value:>3}{unit} ago")
}

/// The tail of the event log, formatted for a bordered pane of `rows` lines.
pub fn recent_log(app: &App, rows: usize) -> Vec<Line<'static>> {
    app.log
        .view(rows)
        .into_iter()
        .map(|line| {
            let colour = match line.level {
                Level::Info => Color::Gray,
                Level::Warn => Color::Yellow,
                Level::Error => Color::Red,
            };
            let mut spans = vec![
                Span::styled(
                    format!("{} ", age_ago(line.at.elapsed().as_secs())),
                    Style::new().fg(DIM),
                ),
                // 5 for the longest label plus a separator, so the message
                // starts at the same column for every level.
                Span::styled(
                    format!("{:<5} ", line.level.label()),
                    Style::new().fg(colour),
                ),
            ];
            for part in &line.spans {
                spans.push(Span::styled(
                    part.text.clone(),
                    Style::new().fg(part.colour.unwrap_or(colour)),
                ));
            }
            Line::from(spans)
        })
        .collect()
}

#[cfg(test)]
mod render_tests {
    use super::*;
    use crate::app::{LinkState, PiShockState};
    use crate::config::Config;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use std::path::PathBuf;

    fn render(page: Page) -> String {
        let mut app = App::new(
            Config::default(),
            PathBuf::from("/tmp/test.toml"),
            true,
            LinkState::Disabled,
            PiShockState::Disabled("test".into()),
        );
        app.page = page;
        render_app(&app)
    }

    /// An app whose log is errors-only: that is what puts the parameter table
    /// (`debug live`) on the status page instead of the dashboard.
    fn debug_app() -> App {
        let mut app = App::new(
            Config::default(),
            PathBuf::from("/tmp/debug-live.toml"),
            true,
            LinkState::Disabled,
            PiShockState::Standby,
        );
        app.log.set_verbose(false);
        app
    }

    /// Every cell of the rendered screen with its foreground colour, so the
    /// tests can tell the white band line from the red cap.
    fn colours(app: &App) -> Vec<Vec<(String, Color)>> {
        let mut terminal = Terminal::new(TestBackend::new(120, 44)).unwrap();
        terminal.draw(|frame| draw(frame, app)).unwrap();
        let buffer = terminal.backend().buffer();
        (0..buffer.area.height)
            .map(|y| {
                (0..buffer.area.width)
                    .map(|x| {
                        let cell = &buffer[(x, y)];
                        (cell.symbol().to_string(), cell.fg)
                    })
                    .collect()
            })
            .collect()
    }

    #[test]
    fn an_unverified_key_shows_in_the_header_and_the_links_card() {
        for (verified, label) in [(true, "online"), (false, "unverified")] {
            let mut app = App::new(
                Config::default(),
                PathBuf::from("/tmp/test.toml"),
                true,
                LinkState::Disabled,
                PiShockState::Running(crate::pishock::Client::idle()),
            );
            app.on_shock_event(crate::pishock::Event::Connected {
                detail: String::new(),
                verified,
            });
            // The log line says it too; only the two status fields count here.
            let screen = render_app(&app);
            let shown = screen
                .lines()
                .filter(|line| line.contains("pishock ") && line.contains(label))
                .count();
            assert_eq!(shown, 2, "{label}:\n{screen}");
        }
    }

    #[test]
    fn the_power_switch_sits_right_of_the_weave_and_flips_with_arming() {
        let mut app = App::new(
            Config::default(),
            PathBuf::from("/tmp/switch.toml"),
            true,
            LinkState::Disabled,
            PiShockState::Standby,
        );

        let off = render_app(&app);
        assert!(off.contains("⏻ OFF"), "{off}");
        assert!(!off.contains("⏻ ON"), "already on: {off}");

        app.armed = true;
        let on = render_app(&app);
        assert!(on.contains("⏻ ON"), "{on}");

        // The plate is on the weave's row and clear of the weave itself.
        let (_, weave_area, _, _) = frame_regions(screen(), app.banners().len());
        let plate = power_switch_rect(screen(), app.banners().len()).expect("no plate on 120 cols");
        assert_eq!(plate.height, 3);
        assert_eq!(plate.y, weave_area.y);

        let row = on.lines().find(|line| line.contains('⇝')).unwrap();
        let weave_start = row.find('⇝').unwrap();
        let weave_end = weave_start + weave(WEAVE, 0).1 as usize;
        assert!(
            plate.x as usize > weave_end,
            "the plate at {} overlaps the weave ending at {weave_end}: {row:?}",
            plate.x
        );
    }

    fn screen() -> Rect {
        Rect::new(0, 0, 120, 45)
    }

    fn render_app(app: &App) -> String {
        // Tall enough for the whole settings table: the assertion below is
        // about section order, not about what a short terminal scrolls to.
        let mut terminal = Terminal::new(TestBackend::new(120, 44)).unwrap();
        terminal.draw(|frame| draw(frame, app)).unwrap();

        let buffer = terminal.backend().buffer();
        let mut text = String::new();
        for y in 0..buffer.area.height {
            for x in 0..buffer.area.width {
                text.push_str(buffer[(x, y)].symbol());
            }
            text.push('\n');
        }
        text
    }

    #[test]
    fn the_weave_is_centred_in_its_band() {
        let (_, width) = weave(WEAVE, 0);
        for armed in [false, true] {
            let mut app = App::new(
                Config::default(),
                PathBuf::from("/tmp/weave.toml"),
                true,
                LinkState::Disabled,
                PiShockState::Standby,
            );
            app.armed = armed;

            let text = render_app(&app);
            let row = text
                .lines()
                .find(|line| line.contains('⇝'))
                .expect("weave missing");
            let column = row.find('⇝').unwrap();
            let expected = (120 - width as usize) / 2;
            assert!(
                column.abs_diff(expected) <= 1,
                "weave at {column}, expected about {expected} (armed={armed})"
            );
        }
    }

    #[test]
    fn the_weave_keeps_graphemes_whole() {
        let (spans, width) = weave(WEAVE, 0);
        let joined: String = spans.iter().map(|span| span.content.to_string()).collect();
        assert_eq!(joined, WEAVE);
        assert_eq!(width as usize, spans.len());
        assert!(
            spans.iter().any(|span| span.content == "⚡︎"),
            "the bolt and its variation selector were split"
        );
    }

    #[test]
    fn the_weave_pulse_moves() {
        let bright = |frame: u64| {
            let (spans, _) = weave(WEAVE, frame);
            spans
                .iter()
                .position(|span| {
                    span.style.fg == Some(Color::Yellow)
                        && span.style.add_modifier.contains(Modifier::BOLD)
                })
                .unwrap_or(0)
        };
        assert_ne!(bright(0), bright(6), "the pulse did not move");
    }

    #[test]
    fn banner_paging_maths() {
        assert_eq!(page_of(0, 0), (0, 1));
        assert_eq!(page_of(3, 0), (0, 1));
        assert_eq!(page_of(4, 0), (0, 2));
        assert_eq!(page_of(4, 9), (1, 2));
        assert_eq!(page_of(7, 2), (2, 3));
    }

    #[test]
    fn banners_sit_on_the_second_line_of_the_header() {
        let mut app = App::new(
            Config::default(),
            PathBuf::from("/tmp/banner.toml"),
            true,
            LinkState::Disabled,
            PiShockState::Standby,
        );
        app.config.account.name = "CUSTOM".into();

        let text = render_app(&app);
        let lines: Vec<&str> = text.lines().collect();
        let row = lines
            .iter()
            .position(|line| line.contains("name is"))
            .expect("no banner row");

        assert!(
            lines[row].starts_with('│'),
            "banner is not inside the header block: {:?}",
            lines[row]
        );
        assert!(
            lines[row - 1].contains("osc "),
            "banner is not directly under the status line: {:?}",
            lines[row - 1]
        );
        assert!(
            lines[row + 1].starts_with('└'),
            "the header did not close after the banner: {:?}",
            lines[row + 1]
        );
    }

    #[test]
    fn log_columns_align_across_levels() {
        let mut app = App::new(
            Config::default(),
            PathBuf::from("/tmp/columns.toml"),
            true,
            LinkState::Disabled,
            PiShockState::Disabled("test".into()),
        );
        app.log.push(Level::Info, "AAAA info line");
        app.log.push(Level::Error, "BBBB error line");

        let text = render_app(&app);
        let info_row = text
            .lines()
            .find(|line| line.contains("AAAA"))
            .expect("info row missing");
        let error_row = text
            .lines()
            .find(|line| line.contains("BBBB"))
            .expect("error row missing");

        assert_eq!(
            info_row.find("AAAA"),
            error_row.find("BBBB"),
            "message columns differ:\n{info_row}\n{error_row}"
        );
    }

    #[test]
    fn single_digit_ages_keep_their_leading_padding() {
        use crate::app::Level;
        use std::time::{Duration, Instant};

        let mut app = App::new(
            Config::default(),
            PathBuf::from("/tmp/age-columns.toml"),
            true,
            LinkState::Disabled,
            PiShockState::Standby,
        );
        app.log.push_at(
            Level::Info,
            Instant::now() - Duration::from_secs(12),
            "TWO-DIGIT",
        );
        app.log.push_at(
            Level::Info,
            Instant::now() - Duration::from_secs(3),
            "ONE-DIGIT",
        );

        let text = render_app(&app);
        let older = text
            .lines()
            .find(|line| line.contains("TWO-DIGIT"))
            .expect("missing 12s line");
        let newer = text
            .lines()
            .find(|line| line.contains("ONE-DIGIT"))
            .expect("missing 3s line");

        assert_eq!(
            older.find("TWO-DIGIT"),
            newer.find("ONE-DIGIT"),
            "the message column shifts with the age width:\n{older}\n{newer}"
        );
    }

    #[test]
    fn log_ages_are_right_aligned_in_a_fixed_eight_columns() {
        let cases = [
            (0, "  0s ago"),
            (4, "  4s ago"),
            (59, " 59s ago"),
            (60, "  1m ago"),
            (3_599, " 59m ago"),
            (3_600, "  1h ago"),
            (86_399, " 23h ago"),
            (86_400, "  1d ago"),
            (999_999, " 11d ago"),
            (86_313_600, "999d ago"),
            (900_000_000, "999d ago"),
        ];
        for (seconds, expected) in cases {
            let text = age_ago(seconds);
            assert_eq!(text, expected, "for {seconds}s");
            assert_eq!(text.chars().count(), 8, "width drifted for {seconds}s");
        }
    }

    #[test]
    fn the_clean_prompt_asks_before_closing() {
        use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

        let mut app = App::new(
            Config::default(),
            PathBuf::from("/tmp/clean-prompt.toml"),
            true,
            LinkState::Disabled,
            PiShockState::Standby,
        );
        app.on_key(KeyEvent::new(KeyCode::Char('q'), KeyModifiers::NONE));

        let text = render_app(&app);
        assert!(text.contains("close?"), "{text}");
        assert!(text.contains("Nothing is unsaved"), "{text}");
        assert!(text.contains("to close"), "{text}");
    }

    #[test]
    fn the_quit_prompt_shows_the_unsaved_fields() {
        use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

        let mut app = App::new(
            Config::default(),
            PathBuf::from("/tmp/prompt.toml"),
            true,
            LinkState::Disabled,
            PiShockState::Disabled("test".into()),
        );
        app.draft.safety.dry_run = !app.draft.safety.dry_run;
        app.on_key(KeyEvent::new(KeyCode::Char('q'), KeyModifiers::NONE));

        let text = render_app(&app);
        assert!(text.contains("unsaved changes"), "{text}");
        assert!(text.contains("dry_run"), "{text}");
        assert!(text.contains("save and quit"), "{text}");
    }

    #[test]
    fn the_last_seen_header_is_padded_from_the_right_border() {
        let text = render_app(&debug_app());
        let line = text
            .lines()
            .find(|line| line.contains("last seen"))
            .expect("no last seen header");
        let after = line.split("last seen").nth(1).unwrap_or("");
        let padding = after.chars().take_while(|c| *c == ' ').count();
        assert!(
            padding >= 2,
            "header is flush against the border ({padding} spaces): {line:?}"
        );
    }

    #[test]
    fn parameter_values_carry_a_faded_gloss() {
        use crate::osc::Arg;

        let mut app = debug_app();
        for (name, value) in [("onoroff", Arg::Bool(true)), ("funtype", Arg::Int(0))] {
            if let Some(view) = app.params.iter_mut().find(|view| view.spec.name == name) {
                view.value = Some(value);
                view.changed_at = Some(std::time::Instant::now());
            }
        }

        let text = render_app(&app);
        assert!(text.contains("true (active)"), "{text}");
        assert!(text.contains("0 (Shock Mode)"), "{text}");
    }

    #[test]
    fn the_last_roll_panel_shows_three_bars() {
        let mut app = App::new(
            Config::default(),
            PathBuf::from("/tmp/gauge.toml"),
            true,
            LinkState::Disabled,
            PiShockState::Standby,
        );
        assert!(render_app(&app).contains("no command yet"));

        app.last_roll = Some(crate::app::LastRoll {
            op: Some(crate::pishock::Op::Shock),
            intensity: 7,
            duration_secs: 3,
            cooldown_secs: 10,
        });
        let text = render_app(&app);
        assert!(text.contains("↯"), "no intensity mark:\n{text}");
        assert!(text.contains("⏱︎"), "no duration mark:\n{text}");
        assert!(text.contains("⟳"), "no cooldown mark:\n{text}");
        assert!(text.contains("7 %"), "the gauge ignored the roll:\n{text}");
        assert!(text.contains("3 s"), "no rolled duration:\n{text}");
        assert!(text.contains("10 s"), "no cooldown:\n{text}");
        let title_row = text
            .lines()
            .find(|row| row.contains("last roll"))
            .expect("no title row")
            .trim_end();
        assert!(text.contains("[ ↯ Shocked ]"), "no shock badge:\n{text}");
        assert!(
            title_row.starts_with("┌ last roll "),
            "the panel title moved: {title_row:?}"
        );
        let cells: Vec<char> = title_row.chars().collect();
        let before = cells
            .iter()
            .position(|cell| *cell == '[')
            .expect("no opening bracket");
        let box_end = cells
            .iter()
            .position(|cell| *cell == '┐')
            .expect("no panel right border");
        let after = box_end
            - cells
                .iter()
                .position(|cell| *cell == ']')
                .expect("no closing bracket");
        assert!(
            before.abs_diff(after) <= 2,
            "the badge is not centred ({before} before, {after} after): {title_row:?}"
        );
        assert!(!text.contains("no command yet"), "{text}");

        app.last_roll = Some(crate::app::LastRoll {
            op: Some(crate::pishock::Op::Vibrate),
            intensity: 7,
            duration_secs: 3,
            cooldown_secs: 10,
        });
        let text = render_app(&app);
        assert!(text.contains("[ ≈ Vibrated ]"), "no vibrate badge:\n{text}");
        assert!(
            !text.contains("Shocked"),
            "the badge kept the old op:\n{text}"
        );

        // A roll restored from history carries no operation, so it shows the
        // bars and leaves the badge out rather than guessing.
        app.last_roll = Some(crate::app::LastRoll {
            op: None,
            intensity: 7,
            duration_secs: 3,
            cooldown_secs: 10,
        });
        let text = render_app(&app);
        assert!(text.contains("7 %"), "{text}");
        assert!(!text.contains("Shocked"), "a guessed badge:\n{text}");
        assert!(!text.contains("Vibrated"), "a guessed badge:\n{text}");
    }

    #[test]
    fn the_header_names_the_two_links() {
        let text = render(Page::Status);
        let row = text.lines().nth(1).expect("no header row");
        assert!(row.contains("osc "), "{row:?}");
        assert!(row.contains("pishock "), "{row:?}");
        assert!(row.contains("mode "), "{row:?}");
        assert!(
            !row.contains("link "),
            "the old osc label is still there: {row:?}"
        );
    }

    #[test]
    fn status_page_lists_the_contract() {
        let text = render_app(&debug_app());
        assert!(text.contains("debug live"), "{text}");
        assert!(text.contains("TouchPoint_0"), "{text}");
        assert!(text.contains("codeon"), "{text}");
        assert!(text.contains("NOT ARMED"), "{text}");
    }

    #[test]
    fn the_default_status_page_is_the_dashboard_without_the_table() {
        let text = render(Page::Status);
        assert!(text.contains(" collar "), "no collar card:\n{text}");
        assert!(text.contains(" activity "), "no activity card:\n{text}");
        assert!(text.contains(" links · avatar "), "no links card:\n{text}");
        assert!(text.contains("band"), "{text}");
        assert!(
            !text.contains("debug live"),
            "the parameter table is showing by default:\n{text}"
        );
        assert!(
            !text.contains("TouchPoint_0"),
            "a parameter name leaked into the dashboard:\n{text}"
        );
    }

    #[test]
    fn v_swaps_the_dashboard_for_the_debug_table() {
        use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

        let mut app = App::new(
            Config::default(),
            PathBuf::from("/tmp/v-toggle.toml"),
            true,
            LinkState::Disabled,
            PiShockState::Standby,
        );
        let v = KeyEvent::new(KeyCode::Char('v'), KeyModifiers::NONE);

        app.on_key(v);
        let text = render_app(&app);
        assert!(text.contains("debug live"), "{text}");
        assert!(text.contains("TouchPoint_0"), "{text}");
        assert!(!text.contains(" links · avatar "), "{text}");

        app.on_key(v);
        let text = render_app(&app);
        assert!(text.contains(" activity "), "v did not go back:\n{text}");
        assert!(!text.contains("debug live"), "{text}");
    }

    #[test]
    fn the_disarmed_band_pauses_and_the_armed_one_carries_the_bolt() {
        let mut app = App::new(
            Config::default(),
            PathBuf::from("/tmp/pause.toml"),
            true,
            LinkState::Disabled,
            PiShockState::Standby,
        );

        let off = render_app(&app);
        assert!(off.contains('⏸'), "no pause glyph while disarmed:\n{off}");
        assert!(
            !off.contains('⚡'),
            "the bolt stayed while disarmed:\n{off}"
        );

        app.armed = true;
        let on = render_app(&app);
        assert!(on.contains('⚡'), "no bolt while armed:\n{on}");
        assert!(
            !on.contains('⏸'),
            "the pause glyph stayed while armed:\n{on}"
        );
    }

    #[test]
    fn the_last_roll_marks_the_band_white_and_the_cap_red() {
        let mut app = App::new(
            Config::default(),
            PathBuf::from("/tmp/marks.toml"),
            true,
            LinkState::Disabled,
            PiShockState::Standby,
        );
        app.last_roll = Some(crate::app::LastRoll {
            op: Some(crate::pishock::Op::Shock),
            intensity: 7,
            duration_secs: 3,
            cooldown_secs: 10,
        });

        let grid = colours(&app);
        let row = grid
            .iter()
            .find(|row| row.iter().any(|(symbol, _)| symbol == "░"))
            .expect("no bar row");
        let start = row
            .iter()
            .position(|(symbol, _)| matches!(symbol.as_str(), "█" | "─" | "░"))
            .expect("no bar cells in the row");
        let marks: Vec<(char, Color)> = row[start..]
            .iter()
            .map(|(symbol, colour)| (symbol.chars().next().unwrap_or(' '), *colour))
            .take_while(|(symbol, _)| matches!(*symbol, '█' | '─' | '░'))
            .collect();

        let count = |wanted: char, colour: Color| {
            marks
                .iter()
                .filter(|(symbol, seen)| *symbol == wanted && *seen == colour)
                .count()
        };
        assert!(
            count('█', Color::Yellow) > 0,
            "no intensity fill: {marks:?}"
        );
        assert!(
            count('─', Color::White) > 0,
            "no white band line: {marks:?}"
        );
        assert!(count('─', Color::Red) > 0, "no red cap line: {marks:?}");

        // The fill, then the band, then the cap: never red inside the band.
        let filled = marks.iter().take_while(|(c, _)| *c == '█').count();
        let first_red = marks
            .iter()
            .position(|(c, colour)| *c == '─' && *colour == Color::Red)
            .expect("no red run");
        assert!(
            first_red > filled,
            "the cap starts inside the fill: {marks:?}"
        );
        assert!(
            marks[first_red..]
                .iter()
                .all(|(c, colour)| *c == '─' && *colour == Color::Red),
            "the cap zone is not solid red: {marks:?}"
        );

        let text = render_app(&app);
        assert!(text.contains("may land"), "no legend:\n{text}");
        assert!(text.contains("capped"), "no legend:\n{text}");
    }

    #[test]
    fn a_hundred_percent_cap_leaves_no_red_on_the_bars() {
        let mut config = Config::default();
        config.safety.hard_cap_percent = 100;
        let mut app = App::new(
            config,
            PathBuf::from("/tmp/no-cap.toml"),
            true,
            LinkState::Disabled,
            PiShockState::Standby,
        );
        app.last_roll = Some(crate::app::LastRoll {
            op: Some(crate::pishock::Op::Shock),
            intensity: 7,
            duration_secs: 3,
            cooldown_secs: 10,
        });

        let grid = colours(&app);
        let row = grid
            .iter()
            .find(|row| row.iter().any(|(symbol, _)| symbol == "░"))
            .expect("no bar row");
        assert!(
            !row.iter()
                .any(|(symbol, colour)| symbol == "─" && *colour == Color::Red),
            "a red cap appeared with a 100 % cap"
        );
    }

    #[test]
    fn settings_page_shows_the_safety_knobs() {
        let text = render(Page::Settings);
        assert!(text.contains("dry_run"), "{text}");
        assert!(text.contains("hard_cap_percent"), "{text}");
        assert!(text.contains("cooldownset"), "{text}");
        assert!(text.contains("apikey"), "{text}");
        assert!(text.contains("share_code"), "{text}");
    }

    #[test]
    fn the_settings_table_orders_its_sections_and_fades_history() {
        let text = render(Page::Settings);
        let account = text.find("@  Account").expect("no account section");
        let safety = text.find("!  Safety").expect("no safety section");
        let historical = text.find("#  Historical").expect("no historical section");

        assert!(account < safety, "account is not first:\n{text}");
        assert!(safety < historical, "history is not last:\n{text}");

        // The old relabels are gone; the legacy keys are what history shows.
        assert!(!text.contains("Overall State"), "{text}");
        assert!(!text.contains("PiShock Mode (mode)"), "{text}");
        assert!(text.contains("GAMEON (gameon)"), "{text}");
        assert!(text.contains("funTPtype (funtype)"), "{text}");
        assert!(text.contains("LastGambaVal"), "{text}");
        assert!(text.contains("NumberofShocks"), "{text}");
        assert!(
            text.contains("historical rows record the last session"),
            "{text}"
        );
    }

    #[test]
    fn every_settings_section_name_starts_in_the_same_column() {
        let text = render(Page::Settings);
        let column_of = |mark: &str, name: &str| {
            let line = text
                .lines()
                .find(|line| line.contains(mark) && line.contains(name))
                .unwrap_or_else(|| panic!("no {name} row:\n{text}"));
            line.find(name)
                .expect("the name is missing from its own row")
        };

        let columns: Vec<usize> = [("@", "Account"), ("!", "Safety"), ("#", "Historical")]
            .into_iter()
            .map(|(mark, name)| column_of(mark, name))
            .collect();

        assert!(
            columns.windows(2).all(|pair| pair[0] == pair[1]),
            "the section names do not share a column: {columns:?}\n{text}"
        );

        // The header labels the names, not the marks.
        let header = text
            .lines()
            .find(|line| line.contains("section") && line.contains("field"))
            .expect("no header row");
        assert_eq!(
            header.find("section"),
            Some(columns[0]),
            "the header is not over the names:\n{header}"
        );
    }

    #[test]
    fn tests_page_shows_the_go_no_go() {
        let text = render(Page::Tests);
        assert!(text.contains("⇄  capture pokes"), "{text}");
        assert!(text.contains("↯  shock 1 s @ 1 %"), "{text}");
        assert!(text.contains("T1.2"), "{text}");
        assert!(!text.contains("codec self-check"), "{text}");
    }

    #[test]
    fn a_text_input_is_a_fixed_width_shaded_band() {
        let mut app = App::new(
            Config::default(),
            PathBuf::from("/tmp/input.toml"),
            true,
            LinkState::Disabled,
            PiShockState::Standby,
        );
        app.page = Page::Settings;
        app.cursor = crate::app::Field::ALL
            .iter()
            .position(|field| *field == crate::app::Field::Username)
            .unwrap();
        app.on_key(ratatui::crossterm::event::KeyEvent::new(
            ratatui::crossterm::event::KeyCode::Enter,
            ratatui::crossterm::event::KeyModifiers::NONE,
        ));

        let mut terminal = Terminal::new(TestBackend::new(120, 40)).unwrap();
        terminal.draw(|frame| draw(frame, &app)).unwrap();
        let buffer = terminal.backend().buffer();

        let y = (0..buffer.area.height)
            .find(|y| {
                let row: String = (0..buffer.area.width)
                    .map(|x| buffer[(x, *y)].symbol())
                    .collect();
                row.contains("username")
            })
            .expect("no username row");
        let shaded = (0..buffer.area.width)
            .filter(|x| buffer[(*x, y)].bg == INPUT_BG)
            .count();
        assert_eq!(
            shaded,
            settings::TEXT_WIDTH,
            "the input band is not a fixed width"
        );
    }

    #[test]
    fn editing_a_saved_secret_shows_stars_and_the_last_four() {
        let mut app = App::new(
            Config::default(),
            PathBuf::from("/tmp/secret.toml"),
            true,
            LinkState::Disabled,
            PiShockState::Standby,
        );
        let key = "5c678926-d19e-4f86".to_owned();
        app.config.account.apikey = key.clone();
        app.draft.account.apikey = key.clone();
        app.saved.account.apikey = key;
        app.page = Page::Settings;
        app.cursor = crate::app::Field::ALL
            .iter()
            .position(|field| *field == crate::app::Field::Apikey)
            .unwrap();
        app.on_key(ratatui::crossterm::event::KeyEvent::new(
            ratatui::crossterm::event::KeyCode::Enter,
            ratatui::crossterm::event::KeyModifiers::NONE,
        ));

        let text = render_app(&app);
        assert!(text.contains("4f86"), "{text}");
        assert!(text.contains('*'), "{text}");
        assert!(
            !text.contains("5c678926"),
            "the stored key is visible:\n{text}"
        );
    }

    #[test]
    fn a_value_editor_shows_arrows_around_the_value() {
        let mut app = App::new(
            Config::default(),
            PathBuf::from("/tmp/arrows.toml"),
            true,
            LinkState::Disabled,
            PiShockState::Standby,
        );
        app.page = Page::Settings;
        app.cursor = crate::app::Field::ALL
            .iter()
            .position(|field| *field == crate::app::Field::HardCap)
            .unwrap();
        app.on_key(ratatui::crossterm::event::KeyEvent::new(
            ratatui::crossterm::event::KeyCode::Enter,
            ratatui::crossterm::event::KeyModifiers::NONE,
        ));

        let text = render_app(&app);
        assert!(text.contains("‹ 20 % ›"), "{text}");
    }
}
