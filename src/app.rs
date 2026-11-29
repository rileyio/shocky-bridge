//! Application state and input handling.
//!
//! M1: OSC is live. The UI drains what the socket thread saw, mirrors values
//! into `ParamView`, counts contact pulses, and can write a handful of test
//! parameters. Nothing decides to fire a PiShock command yet — that is M3.

use std::collections::{HashSet, VecDeque};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use ratatui::crossterm::event::{
    KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::style::Color;

use crate::config::{Config, Severity};
use crate::engine::{BandRepair, EngineAction, Mode, STATE_PUSH};
use crate::logfile::LogFile;
use crate::osc::{Arg, Inbound, Link};
use crate::params::{self, Kind, PARAMS, ParamSpec};
use crate::pishock::{Client, Command, Event as ShockEvent, Op};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Status,
    Settings,
    Tests,
}

impl Page {
    pub const ALL: [Page; 3] = [Page::Status, Page::Settings, Page::Tests];

    pub fn title(self) -> &'static str {
        match self {
            Page::Status => "Status",
            Page::Settings => "Settings",
            Page::Tests => "Tests",
        }
    }

    pub fn next(self) -> Self {
        match self {
            Page::Status => Page::Settings,
            Page::Settings => Page::Tests,
            Page::Tests => Page::Status,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Info,
    Warn,
    Error,
}

impl Level {
    pub fn label(self) -> &'static str {
        match self {
            Level::Info => "info",
            Level::Warn => "warn",
            Level::Error => "error",
        }
    }
}

pub struct LogSpan {
    pub text: String,
    pub colour: Option<Color>,
}

impl LogSpan {
    pub fn new(text: impl Into<String>, colour: Option<Color>) -> Self {
        Self {
            text: text.into(),
            colour,
        }
    }
}

pub struct LogLine {
    pub at: Instant,
    pub level: Level,
    pub spans: Vec<LogSpan>,
}

impl LogLine {
    #[cfg(test)]
    pub fn text(&self) -> String {
        self.spans.iter().map(|span| span.text.as_str()).collect()
    }
}

pub struct EventLog {
    lines: VecDeque<LogLine>,
    capacity: usize,
    verbose: bool,
    /// Lines scrolled above the tail. Zero means "follow new lines".
    scroll: usize,
    /// The stored copy, when a log file is open.
    file: Option<LogFile>,
}

impl EventLog {
    pub fn new(capacity: usize) -> Self {
        Self {
            lines: VecDeque::with_capacity(capacity),
            capacity,
            verbose: true,
            scroll: 0,
            file: None,
        }
    }

    /// Start mirroring every line to `file`. `verbose` stays a display filter:
    /// the stored copy always keeps the whole session.
    pub fn attach_file(&mut self, file: LogFile) {
        self.file = Some(file);
    }

    pub fn push(&mut self, level: Level, text: impl Into<String>) {
        self.push_line(level, vec![LogSpan::new(text, None)]);
    }

    /// A line with per-segment colours; the level colour is the fallback.
    pub fn push_spans(&mut self, level: Level, spans: Vec<LogSpan>) {
        self.push_line(level, spans);
    }

    fn push_line(&mut self, level: Level, spans: Vec<LogSpan>) {
        // While backreading, keep the view anchored to the lines being read.
        // A line hidden by the filter cannot have moved anything.
        let visible = self.verbose || level != Level::Info;
        if visible && self.scroll > 0 {
            self.scroll += 1;
        }
        if self.lines.len() == self.capacity {
            self.lines.pop_front();
            self.scroll = self.scroll.saturating_sub(1);
        }
        let text: String = spans.iter().map(|span| span.text.as_str()).collect();
        self.lines.push_back(LogLine {
            at: Instant::now(),
            level,
            spans,
        });
        self.mirror(level, &text);
    }

    /// Append to the open file, and close it for the session if that fails.
    /// The warning that follows is pushed after the line it failed on, and
    /// cannot recurse: the sink is already gone.
    fn mirror(&mut self, level: Level, text: &str) {
        let Some(file) = self.file.as_mut() else {
            return;
        };
        let failure = file.write(level, text).err();
        if let Some(reason) = failure {
            self.file = None;
            self.push_line(
                Level::Warn,
                vec![LogSpan::new(format!("log file disabled: {reason}"), None)],
            );
        }
    }

    #[cfg(test)]
    pub fn push_at(&mut self, level: Level, at: Instant, text: impl Into<String>) {
        self.lines.push_back(LogLine {
            at,
            level,
            spans: vec![LogSpan::new(text, None)],
        });
    }

    #[cfg(test)]
    pub fn iter(&self) -> impl Iterator<Item = &LogLine> {
        self.lines.iter()
    }

    pub fn len(&self) -> usize {
        self.lines.len()
    }

    pub fn verbose(&self) -> bool {
        self.verbose
    }

    pub fn set_verbose(&mut self, verbose: bool) {
        self.verbose = verbose;
    }

    pub fn scroll(&self) -> usize {
        self.scroll
    }

    pub fn scroll_by(&mut self, delta: i32) {
        self.scroll = (self.scroll as i32 + delta).max(0) as usize;
    }

    pub fn scroll_to_top(&mut self) {
        self.scroll = self.lines.len().saturating_sub(1);
    }

    pub fn scroll_to_bottom(&mut self) {
        self.scroll = 0;
    }

    /// The `height` lines to draw, honouring the filter and the scroll offset.
    pub fn view(&self, height: usize) -> Vec<&LogLine> {
        let visible: Vec<&LogLine> = self
            .lines
            .iter()
            .filter(|line| self.verbose || line.level != Level::Info)
            .collect();
        let start = visible.len().saturating_sub(height + self.scroll);
        visible.into_iter().skip(start).take(height).collect()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BannerTone {
    Warn,
    Info,
}

pub struct Banner {
    pub text: String,
    pub tone: BannerTone,
}

/// How long a test notice stays in the banner band.
pub const NOTICE_TTL: Duration = Duration::from_secs(10);

/// A transient banner raised by a test. The header draws it until it expires;
/// a repeated message refreshes the existing notice rather than stacking.
pub struct Notice {
    pub text: String,
    pub tone: BannerTone,
    pub expires: Instant,
}

pub struct ParamView {
    pub spec: &'static ParamSpec,
    pub value: Option<Arg>,
    pub changed_at: Option<Instant>,
}

/// How the OSC link is doing, for the header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkHealth {
    Disabled,
    Failed,
    Waiting,
    Idle,
    Live,
}

pub enum LinkState {
    Disabled,
    Failed(String),
    Running(Link),
}

pub enum PiShockState {
    /// Not armed: no connection is opened at all.
    Standby,
    Disabled(String),
    Failed(String),
    Running(Client),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShockHealth {
    Online,
    Connecting,
    Off,
    Failed,
}

#[derive(Debug, Clone, Default)]
pub struct LinkStatus {
    pub rx: u64,
    pub tx: u64,
    pub errors: u64,
    pub last_rx: Option<Instant>,
}

/// Counts contact pulses. This is the measurement behind T1.2: if rising edges
/// arrive at all, the one-frame pulse survives VRChat's OSC batching.
#[derive(Debug, Clone, Default)]
pub struct Capture {
    pub active: bool,
    pub started: Option<Instant>,
    pub rises: u32,
    pub falls: u32,
    pub last_width: Option<Duration>,
    up_at: Option<Instant>,
}

impl Capture {
    pub fn start(&mut self) {
        *self = Self {
            active: true,
            started: Some(Instant::now()),
            ..Self::default()
        };
    }

    pub fn stop(&mut self) {
        self.active = false;
    }
}

/// Where a test runs, and therefore what it is allowed to touch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TestTarget {
    /// The OSC link only. Never reaches the PiShock API.
    Osc,
    /// A real PiShock command. Only allowed while armed.
    PiShock,
}

impl TestTarget {
    /// A one-cell mark for the Tests table's glyph column.
    pub fn icon(self) -> &'static str {
        match self {
            TestTarget::Osc => "⇄",
            // One cell wide: `⚡` measures two cells in terminal width tables,
            // and a two-cell glyph tears the row it is drawn in. The zigzag
            // keeps the lightning meaning without that hazard.
            TestTarget::PiShock => "↯",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TestAction {
    Capture,
    SimulatePoke,
    SendRandomnum,
    ClearCooldown,
    Beep,
    Vibrate,
    Shock,
}

impl TestAction {
    pub const ALL: [TestAction; 7] = [
        TestAction::Capture,
        TestAction::SimulatePoke,
        TestAction::SendRandomnum,
        TestAction::ClearCooldown,
        TestAction::Beep,
        TestAction::Vibrate,
        TestAction::Shock,
    ];

    pub fn target(self) -> TestTarget {
        match self {
            TestAction::Capture
            | TestAction::SimulatePoke
            | TestAction::SendRandomnum
            | TestAction::ClearCooldown => TestTarget::Osc,
            TestAction::Beep | TestAction::Vibrate | TestAction::Shock => TestTarget::PiShock,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            TestAction::Capture => "capture pokes (T1.2)",
            TestAction::SimulatePoke => "simulate poke",
            TestAction::SendRandomnum => "send randomnum",
            TestAction::ClearCooldown => "clear cooldownbool",
            TestAction::Beep => "beep 1 s",
            TestAction::Vibrate => "vibrate 1 s @ 1 %",
            TestAction::Shock => "shock 1 s @ 1 %",
        }
    }

    pub fn note(self) -> &'static str {
        match self {
            TestAction::Capture => "counts rising edges; 20 pokes settles the go/no-go",
            TestAction::SimulatePoke => "writes TouchPoint_0 with an echo guard",
            TestAction::SendRandomnum => "the collar should show this as a percentage",
            TestAction::ClearCooldown => "releases the cooldown face in mode 2",
            TestAction::Beep => "the safe first command; no intensity surprise",
            TestAction::Vibrate => "after the beep succeeds",
            TestAction::Shock => "deliberate: 1 % for 1 s, never automatic",
        }
    }
}

/// Values offered by `send randomnum`, so the digit can be checked.
pub const TEST_VALUES: [f32; 5] = [0.05, 0.25, 0.5, 0.75, 1.0];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Section {
    Account,
    Safety,
    PiShock,
    Historical,
}

impl Section {
    /// The mark in the settings table's narrow glyph column.
    ///
    /// Deliberately one cell wide. The emoji these replace measured two cells
    /// in the buffer but not always the same width in a terminal, which broke
    /// the column's left edge and gave the renderer room to tear a whole row.
    pub fn icon(self) -> &'static str {
        match self {
            Section::Account => "@",
            Section::Safety => "!",
            Section::PiShock => "~",
            Section::Historical => "#",
        }
    }

    /// The section's name, in its own column so every name shares a left edge.
    pub fn name(self) -> &'static str {
        match self {
            Section::Account => "Account",
            Section::Safety => "Safety",
            Section::PiShock => "PiShock",
            // The only section that cannot be edited: it records the last
            // session, it does not steer this one.
            Section::Historical => "Historical",
        }
    }

    pub fn is_historical(self) -> bool {
        self == Section::Historical
    }
}

/// A text field being edited. `original` is the raw saved value; secrets are
/// only ever committed when the buffer differs from it, so a masked display
/// can never overwrite a real key.
pub struct Editor {
    pub field: Field,
    pub buffer: String,
    pub original: String,
    /// True once a saved secret has been cleared for replacement.
    pub replacement: bool,
}

/// A bool, number, percentage or choice being changed with the inline arrows.
/// `before` keeps only the field's value for an Esc revert, not the whole
/// config: a roll can update history while this editor is open.
pub struct ValueEditor {
    pub field: Field,
    pub before: Config,
}

/// What the status page needs from the engine and the send history, whose
/// fields the UI cannot reach on its own. Read-only and cheap: it reports the
/// ranges a roll would use *now*, so a Settings save shows up immediately.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LiveView {
    /// The band a roll would use, percent: `(floor, ceiling)`.
    pub band: (i32, i32),
    /// The safety cap on intensity, percent.
    pub cap: i32,
    /// The duration range a roll would use, seconds: `(1, ceiling)`.
    pub duration: (i32, i32),
    /// The safety cap on duration, seconds.
    pub duration_cap: i32,
    /// The cooldown that would follow a roll, seconds.
    pub cooldown: u64,
    /// Commands sent in the last minute, and the per-minute limit.
    pub rate: (usize, u32),
    /// Seconds of the current cooldown left, if one is running.
    pub cooldown_left: Option<u64>,
}

/// The parameters of the last command the engine actually rolled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LastRoll {
    /// The operation that went out, after `swap_modes`. `None` for a roll
    /// restored from history, which records no operation.
    pub op: Option<Op>,
    pub intensity: u8,
    pub duration_secs: u8,
    pub cooldown_secs: u64,
}

/// How long an inbound contact change is ignored after we wrote one ourselves.
const ECHO_WINDOW: Duration = Duration::from_millis(500);

/// How often the idle face changes while nothing is rolled, riding the
/// ten-second push.
const FACE_INTERVAL: Duration = Duration::from_secs(20);

/// The shortest gap between two notification beeps. A beep is an HTTPS
/// request, so a spammed contact pulse must not become a stream of them.
const NOTICE_FLOOR: Duration = Duration::from_secs(1);

/// How long a queued beep may go unanswered before another is allowed. Stops
/// a lost worker from silencing the setting forever.
const NOTICE_TIMEOUT: Duration = Duration::from_secs(15);

struct PendingWrite {
    due: Instant,
    address: String,
    args: Vec<Arg>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    DryRun,
    HardCap,
    MaxDuration,
    MaxPerMinute,
    RequirePower,
    SwapModes,
    NotifyBeep,
    WarnNameOverride,
    Transport,
    Protocol,
    Username,
    Apikey,
    Name,
    ShareCode,
    GameOn,
    MinRoll,
    MaxRoll,
    Duration,
    CooldownSet,
    Funtype,
    LastGambaVal,
    NumberOfShocks,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FieldKind {
    Toggle,
    Number,
    Choice,
    Text,
}

impl Field {
    /// In display order: the three live sections first, historical at the
    /// bottom.
    pub const ALL: [Field; 22] = [
        Field::Username,
        Field::Apikey,
        Field::Name,
        Field::ShareCode,
        Field::DryRun,
        Field::HardCap,
        Field::MaxDuration,
        Field::MaxPerMinute,
        Field::RequirePower,
        Field::SwapModes,
        Field::NotifyBeep,
        Field::WarnNameOverride,
        Field::Transport,
        Field::Protocol,
        Field::GameOn,
        Field::MinRoll,
        Field::MaxRoll,
        Field::Duration,
        Field::CooldownSet,
        Field::Funtype,
        Field::LastGambaVal,
        Field::NumberOfShocks,
    ];

    pub fn section(self) -> Section {
        match self {
            Field::Username | Field::Apikey | Field::Name | Field::ShareCode => Section::Account,
            Field::DryRun
            | Field::HardCap
            | Field::MaxDuration
            | Field::MaxPerMinute
            | Field::RequirePower
            | Field::WarnNameOverride
            | Field::SwapModes
            | Field::NotifyBeep => Section::Safety,
            Field::Transport | Field::Protocol => Section::PiShock,
            Field::GameOn
            | Field::MinRoll
            | Field::MaxRoll
            | Field::Duration
            | Field::CooldownSet
            | Field::Funtype
            | Field::LastGambaVal
            | Field::NumberOfShocks => Section::Historical,
        }
    }

    /// Historical values are shown, never edited: the collar owns them now.
    pub fn is_historical(self) -> bool {
        self.section().is_historical()
    }

    pub fn label(self) -> &'static str {
        match self {
            Field::DryRun => "dry_run",
            Field::HardCap => "hard_cap_percent",
            Field::MaxDuration => "max_duration_secs",
            Field::MaxPerMinute => "max_commands_per_minute",
            Field::RequirePower => "require_power",
            Field::SwapModes => "swap_modes",
            Field::NotifyBeep => "notify_beep",
            Field::WarnNameOverride => "warn_name_override",
            Field::Transport => "transport",
            Field::Protocol => "broker_protocol",
            Field::Username => "username",
            Field::Apikey => "apikey",
            Field::Name => "name",
            Field::ShareCode => "share_code",
            // The legacy keys, unchanged, so both files read as the same words.
            Field::GameOn => "gameon",
            Field::MinRoll => "minroll",
            Field::MaxRoll => "maxroll",
            Field::Duration => "duration",
            Field::CooldownSet => "cooldownset",
            Field::Funtype => "funtype",
            Field::LastGambaVal => "last_gamba_val",
            Field::NumberOfShocks => "number_of_shocks",
        }
    }

    /// What the settings table shows. Clearer than the config key, with the
    /// legacy key kept in brackets so existing configs still read as
    /// themselves.
    pub fn display_label(self) -> (String, &'static str) {
        match self {
            Field::GameOn => ("GAMEON".into(), "gameon"),
            Field::Funtype => ("funTPtype".into(), "funtype"),
            Field::LastGambaVal => ("LastGambaVal".into(), ""),
            Field::NumberOfShocks => ("NumberofShocks".into(), ""),
            _ => (self.label().into(), ""),
        }
    }

    pub fn kind(self) -> FieldKind {
        match self {
            Field::DryRun
            | Field::RequirePower
            | Field::SwapModes
            | Field::NotifyBeep
            | Field::WarnNameOverride => FieldKind::Toggle,
            Field::Transport | Field::Protocol => FieldKind::Choice,
            Field::Username | Field::Apikey | Field::Name | Field::ShareCode => FieldKind::Text,
            _ => FieldKind::Number,
        }
    }

    pub fn value(self, config: &Config) -> String {
        let history = &config.history;
        match self {
            Field::DryRun => on_off(config.safety.dry_run),
            Field::HardCap => format!("{} %", config.safety.hard_cap_percent),
            Field::MaxDuration => format!("{} s", config.safety.max_duration_secs),
            Field::MaxPerMinute => format!("{} / min", config.safety.max_commands_per_minute),
            Field::RequirePower => on_off(config.safety.require_power),
            Field::SwapModes => on_off(config.safety.swap_modes),
            Field::NotifyBeep => on_off(config.safety.notify_beep),
            Field::WarnNameOverride => on_off(config.safety.warn_name_override),
            Field::Transport => config.pishock.transport.label().into(),
            Field::Protocol => config.pishock.broker_protocol.label().into(),
            Field::GameOn => on_off(history.gameon),
            Field::MinRoll => format!("{} %", history.minroll),
            Field::MaxRoll => format!("{} %", history.maxroll),
            Field::Duration => format!("{} s", history.duration),
            Field::CooldownSet => format!("{} s", history.cooldownset),
            Field::Funtype => format!(
                "{} ({})",
                history.funtype,
                crate::engine::Mode::from_int(history.funtype as i32).label()
            ),
            Field::LastGambaVal => format!("{} %", history.last_gamba_val),
            Field::NumberOfShocks => history.number_of_shocks.to_string(),
            Field::Username | Field::Apikey | Field::Name | Field::ShareCode => {
                let raw = self.raw(config);
                if self.is_secret() {
                    masked(&raw)
                } else if raw.is_empty() {
                    "(not set)".into()
                } else {
                    raw.to_owned()
                }
            }
        }
    }

    /// The value as stored, never masked. Used for change detection so two
    /// different secrets with the same tail still count as a change.
    pub fn raw(self, config: &Config) -> String {
        match self {
            Field::Username => config.account.username.clone(),
            Field::Apikey => config.account.apikey.clone(),
            Field::Name => config.account.name.clone(),
            Field::ShareCode => config.account.code.clone(),
            _ => self.value(config),
        }
    }

    pub fn is_secret(self) -> bool {
        matches!(self, Field::Apikey | Field::ShareCode)
    }

    pub fn set_text(self, config: &mut Config, value: String) {
        match self {
            Field::Username => config.account.username = value,
            Field::Apikey => config.account.apikey = value,
            Field::Name => config.account.name = value,
            Field::ShareCode => config.account.code = value,
            _ => {}
        }
    }

    /// `false` means "nothing changed": historical rows and text fields are
    /// not adjustable here.
    pub fn adjust(self, config: &mut Config, direction: i32) -> bool {
        if self.is_historical() {
            return false;
        }
        match self.kind() {
            FieldKind::Toggle => {
                match self {
                    Field::DryRun => config.safety.dry_run = !config.safety.dry_run,
                    Field::RequirePower => {
                        config.safety.require_power = !config.safety.require_power
                    }
                    Field::SwapModes => config.safety.swap_modes = !config.safety.swap_modes,
                    Field::NotifyBeep => config.safety.notify_beep = !config.safety.notify_beep,
                    Field::WarnNameOverride => {
                        config.safety.warn_name_override = !config.safety.warn_name_override
                    }
                    _ => return false,
                };
                true
            }
            FieldKind::Choice => {
                match self {
                    Field::Transport => config.pishock.transport = config.pishock.transport.next(),
                    Field::Protocol => {
                        config.pishock.broker_protocol = config.pishock.broker_protocol.next()
                    }
                    _ => return false,
                };
                true
            }
            FieldKind::Text => false,
            FieldKind::Number => {
                let step = if direction >= 0 { 1 } else { -1 };
                match self {
                    Field::HardCap => {
                        config.safety.hard_cap_percent =
                            (config.safety.hard_cap_percent + step).clamp(1, 100)
                    }
                    Field::MaxDuration => {
                        config.safety.max_duration_secs = (config.safety.max_duration_secs + step)
                            .clamp(1, crate::config::MAX_DURATION_SECS)
                    }
                    Field::MaxPerMinute => {
                        config.safety.max_commands_per_minute =
                            (config.safety.max_commands_per_minute as i32 + step).clamp(1, 60)
                                as u32
                    }
                    _ => return false,
                };
                true
            }
        }
    }

    /// Inclusive bounds for a numeric field. `None` for bools and choices,
    /// whose arrows are always active.
    pub fn bounds(self) -> Option<(i32, i32)> {
        match self {
            Field::HardCap => Some((1, 100)),
            Field::MaxDuration => Some((1, crate::config::MAX_DURATION_SECS)),
            Field::MaxPerMinute => Some((1, 60)),
            _ => None,
        }
    }

    pub fn number(self, config: &Config) -> Option<i32> {
        match self {
            Field::HardCap => Some(config.safety.hard_cap_percent),
            Field::MaxDuration => Some(config.safety.max_duration_secs),
            Field::MaxPerMinute => Some(config.safety.max_commands_per_minute as i32),
            _ => None,
        }
    }

    /// Copy one field's value from `from` into `to`. Used by the inline value
    /// editor's Esc revert without touching history counters.
    pub fn copy_from(self, from: &Config, to: &mut Config) {
        match self {
            Field::DryRun => to.safety.dry_run = from.safety.dry_run,
            Field::HardCap => to.safety.hard_cap_percent = from.safety.hard_cap_percent,
            Field::MaxDuration => to.safety.max_duration_secs = from.safety.max_duration_secs,
            Field::MaxPerMinute => {
                to.safety.max_commands_per_minute = from.safety.max_commands_per_minute
            }
            Field::RequirePower => to.safety.require_power = from.safety.require_power,
            Field::SwapModes => to.safety.swap_modes = from.safety.swap_modes,
            Field::NotifyBeep => to.safety.notify_beep = from.safety.notify_beep,
            Field::WarnNameOverride => {
                to.safety.warn_name_override = from.safety.warn_name_override
            }
            Field::Transport => to.pishock.transport = from.pishock.transport,
            Field::Protocol => to.pishock.broker_protocol = from.pishock.broker_protocol,
            Field::Username => to.account.username = from.account.username.clone(),
            Field::Apikey => to.account.apikey = from.account.apikey.clone(),
            Field::Name => to.account.name = from.account.name.clone(),
            Field::ShareCode => to.account.code = from.account.code.clone(),
            Field::GameOn => to.history.gameon = from.history.gameon,
            Field::MinRoll => to.history.minroll = from.history.minroll,
            Field::MaxRoll => to.history.maxroll = from.history.maxroll,
            Field::Duration => to.history.duration = from.history.duration,
            Field::CooldownSet => to.history.cooldownset = from.history.cooldownset,
            Field::Funtype => to.history.funtype = from.history.funtype,
            Field::LastGambaVal => to.history.last_gamba_val = from.history.last_gamba_val,
            Field::NumberOfShocks => to.history.number_of_shocks = from.history.number_of_shocks,
        }
    }
}

fn masked(value: &str) -> String {
    if value.is_empty() {
        return "(not set)".into();
    }
    let chars: Vec<char> = value.chars().collect();
    if chars.len() <= 4 {
        return "…".into();
    }
    format!("…{}", chars[chars.len() - 4..].iter().collect::<String>())
}

fn on_off(value: bool) -> String {
    if value { "on".into() } else { "off".into() }
}

pub struct App {
    /// The live, effective config. Settings edits go to `draft` and only
    /// replace this after a successful save.
    pub config: Config,
    /// The settings page's working copy. Historical counters are mirrored
    /// into it as they change, so a save never writes a stale count.
    pub draft: Config,
    pub config_path: PathBuf,
    pub page: Page,
    pub params: Vec<ParamView>,
    pub log: EventLog,
    pub cursor: usize,
    pub param_cursor: usize,
    pub test_cursor: usize,
    pub test_value: usize,
    pub quit: bool,
    /// The power switch: open means the PiShock client runs and rolls can fire.
    /// Never saved, never loaded, always off at launch.
    pub armed: bool,
    pub saved: Config,
    pub quit_prompt: Option<Vec<String>>,
    /// Set when leaving Settings with unsaved changes; the value is the page
    /// the user asked for.
    pub leave_prompt: Option<Page>,
    pub editing: Option<Editor>,
    pub value_edit: Option<ValueEditor>,
    pub notices: Vec<Notice>,
    pub last_roll: Option<LastRoll>,
    pub banner_page: usize,
    inflight: VecDeque<Command>,
    cooldown_until: Option<Instant>,
    pub saved_at: Option<Instant>,
    pub frame: u64,
    pub link: LinkState,
    pub link_status: LinkStatus,
    pub pishock: PiShockState,
    pub pishock_detail: Option<String>,
    sent_at: VecDeque<Instant>,
    pub capture: Capture,
    pub pokes: u32,
    pub last_poke: Option<Instant>,
    seen_unknown: HashSet<String>,
    echo_guard: Option<Instant>,
    pending: Vec<PendingWrite>,
    /// The idle face last written to the avatar.
    idle_face: i32,
    /// When the idle face last changed.
    face_rotated_at: Option<Instant>,
    /// The opt-in notification beep worker. Present only when `notify_beep`
    /// is on and the credentials are complete.
    notifier: Option<crate::pishock::notice::Notifier>,
    /// When a beep was queued and has not been answered yet.
    beep_in_flight: Option<Instant>,
    /// Set after the API rejected a beep: one loud line beats a stream of
    /// them. A Settings save clears it.
    beep_failed: bool,
    last_beep_at: Option<Instant>,
    /// The last effective band a line was written for, so a raw value moving
    /// under an unchanged clip stays quiet. `(lo, hi, repair, clipped)`.
    last_band: Option<(i32, i32, Option<BandRepair>, bool)>,
    /// The last effective duration and whether a cap was biting it.
    last_duration: Option<(i32, bool)>,
    /// Test hook: every reason a beep was allowed to go out.
    #[cfg(test)]
    pub beep_events: Vec<String>,
    /// When the disarmed "gates closed" pair was last written. `None` means it
    /// has not gone out yet, so the first tick after launch sends it.
    gate_closed_at: Option<Instant>,
    engine: crate::engine::Engine,
}

impl App {
    pub fn new(
        config: Config,
        config_path: PathBuf,
        created: bool,
        link: LinkState,
        pishock: PiShockState,
    ) -> Self {
        Self::with_log_file(config, config_path, created, link, pishock, None)
    }

    /// The same constructor, with the stored log attached before the startup
    /// lines are written — otherwise the first thing the file would miss is
    /// the config path and the problems found in it.
    pub fn with_log_file(
        config: Config,
        config_path: PathBuf,
        created: bool,
        link: LinkState,
        pishock: PiShockState,
        file: Option<LogFile>,
    ) -> Self {
        let mut log = EventLog::new(500);
        if let Some(file) = file {
            let path = file.path().to_owned();
            log.attach_file(file);
            log.push(Level::Info, format!("log file: {}", path.display()));
        }
        let saved = config.clone();
        let draft = config.clone();
        let last_roll = (config.history.last_gamba_val > 0).then(|| LastRoll {
            // History keeps the digits but not what was sent, so the panel
            // leaves its badge blank until this session's first real roll.
            op: None,
            intensity: config.history.last_gamba_val.clamp(0, 255) as u8,
            duration_secs: config
                .history
                .duration
                .clamp(1, crate::config::MAX_DURATION_SECS) as u8,
            cooldown_secs: config.history.cooldownset.max(0) as u64,
        });
        let hard_cap = config.safety.hard_cap_percent;
        // The avatar owns the live values; history only seeds them until the
        // first OSC read arrives.
        let history = config.history.clone();
        let swap = config.safety.swap_modes;
        let max_duration = config.safety.max_duration_secs;
        // A time-derived seed: different every run, never zero.
        let seed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_nanos() as u64 ^ d.as_secs())
            .unwrap_or(1)
            .max(1);
        let mut app = Self {
            config,
            draft,
            config_path,
            page: Page::Status,
            params: PARAMS
                .iter()
                .map(|spec| ParamView {
                    spec,
                    value: None,
                    changed_at: None,
                })
                .collect(),
            log,
            cursor: 0,
            param_cursor: 0,
            test_cursor: 0,
            test_value: 2,
            quit: false,
            armed: false,
            saved,
            quit_prompt: None,
            leave_prompt: None,
            editing: None,
            value_edit: None,
            notices: Vec::new(),
            last_roll,
            banner_page: 0,
            inflight: VecDeque::new(),
            cooldown_until: None,
            saved_at: None,
            frame: 0,
            link,
            link_status: LinkStatus::default(),
            pishock,
            pishock_detail: None,
            sent_at: VecDeque::new(),
            capture: Capture::default(),
            pokes: 0,
            last_poke: None,
            seen_unknown: HashSet::new(),
            echo_guard: None,
            pending: Vec::new(),
            idle_face: 0,
            face_rotated_at: None,
            notifier: None,
            beep_in_flight: None,
            beep_failed: false,
            last_beep_at: None,
            last_band: None,
            last_duration: None,
            #[cfg(test)]
            beep_events: Vec::new(),
            gate_closed_at: None,
            engine: crate::engine::Engine::new(
                seed,
                Mode::from_int(history.funtype as i32),
                history.minroll,
                history.maxroll,
                history.duration,
                history.cooldownset,
            ),
        };
        app.engine.set_hard_cap(hard_cap);
        app.engine.set_swap(swap);
        app.engine.set_max_duration(max_duration);
        app.engine
            .set_require_power(app.config.safety.require_power);

        if created {
            app.log.push(
                Level::Info,
                format!("created default config at {}", app.config_path.display()),
            );
            app.log.push(
                Level::Warn,
                "fill in [account] (or run --import-legacy) before arming",
            );
        } else {
            app.log.push(
                Level::Info,
                format!("config: {}", app.config_path.display()),
            );
        }

        for problem in app.config.validate() {
            let level = match problem.severity {
                Severity::Warn => Level::Warn,
                Severity::Error => Level::Error,
            };
            app.log.push(level, problem.message);
        }

        match &app.link {
            LinkState::Disabled => app
                .log
                .push(Level::Warn, "OSC disabled (--no-osc): the UI is inert"),
            LinkState::Failed(err) => app
                .log
                .push(Level::Error, format!("OSC unavailable: {err}")),
            LinkState::Running(link) => app.log.push(
                Level::Info,
                format!(
                    "OSC listening on {}, sending to {}",
                    link.listen, link.send_to
                ),
            ),
        }

        match &app.pishock {
            PiShockState::Standby => app.log.push(
                Level::Info,
                "PiShock not armed — press p (or click the switch) to connect",
            ),
            PiShockState::Disabled(reason) => app
                .log
                .push(Level::Warn, format!("PiShock disabled: {reason}")),
            PiShockState::Failed(reason) => app
                .log
                .push(Level::Error, format!("PiShock failed: {reason}")),
            PiShockState::Running(_) => app.log.push(
                Level::Info,
                format!(
                    "PiShock starting ({})",
                    app.config.pishock.transport.label()
                ),
            ),
        }

        // The historical band may already need a repair or a cap. Seed the
        // notes silently: `validate` has just said its piece, and repetition
        // at launch would only add noise.
        let band = app.engine.effective_band();
        app.last_band = Some((band.lo, band.hi, band.repair, band.is_clipped()));
        let duration = app.engine.effective_duration();
        app.last_duration = Some((duration, app.engine.duration_clamped()));
        app.sync_notifier();

        app
    }

    pub fn tick(&mut self) {
        self.frame = self.frame.wrapping_add(1);
        let now = Instant::now();
        self.notices.retain(|notice| notice.expires > now);

        // A restarted bridge must not inherit an open gate from a process that
        // died without `shutdown()`. Re-assert the disarmed posture before
        // anything else, so a poke in this tick cannot reach the avatar.
        self.hold_gates_closed(now);

        for action in self.engine.tick(now) {
            self.apply(action);
        }

        self.flush_pending();
        self.drain_inbound();
        self.drain_beeps();
        self.drain_shock();
    }

    /// Keep the avatar's gates shut while the bridge is disarmed.
    ///
    /// The asset gates every touch reaction on `codeon`, and its own
    /// shock/vibration states latch `cooldownbool`. A process killed without
    /// `shutdown()` leaves `codeon = true` on a loaded collar; the restarted
    /// app starts disarmed and writes nothing, so the next poke would enter the
    /// asset's cooldown state with no one to clear it. Writing the pair at
    /// startup and every ten seconds makes "disarmed" the authoritative state.
    fn hold_gates_closed(&mut self, now: Instant) {
        if self.armed || !self.osc_writable() {
            return;
        }
        if self
            .gate_closed_at
            .is_some_and(|at| now.duration_since(at) < STATE_PUSH)
        {
            return;
        }

        let first = self.gate_closed_at.is_none();
        self.gate_closed_at = Some(now);
        let _ = self.send_param("codeon", Arg::Bool(false));
        self.release_cooldown_face();
        if first {
            self.log.push(
                Level::Info,
                "avatar gates closed while disarmed (codeon = false)",
            );
        }
    }

    fn osc_writable(&self) -> bool {
        matches!(self.link, LinkState::Running(_))
    }

    /// Write `cooldownbool = false`. The asset's own shock/vibration states set
    /// it true, and in `funtype` 2 it is the only thing that leaves the
    /// cooldown face, so the companion is the one that has to release it.
    fn release_cooldown_face(&mut self) -> bool {
        self.osc_writable() && self.send_param("cooldownbool", Arg::Bool(false))
    }

    fn apply(&mut self, action: EngineAction) {
        match action {
            EngineAction::Fire(command) => self.engine_command(command, true),
            EngineAction::Idle => {
                self.log.push(
                    Level::Info,
                    "poke ignored: idle is active (funtype 2) — nothing sent",
                );
                // The asset still jumps into its shock/vibration states in
                // mode 2 and latches `cooldownbool`; release it so the face
                // cannot stick there.
                self.release_cooldown_face();
            }
            EngineAction::SetCooldownBool => {
                let _ = self.send_param("cooldownbool", Arg::Bool(true));
            }
            EngineAction::ClearCooldownBool(at) => {
                let address = params::address(&self.config.osc.prefix, "cooldownbool");
                self.pending.push(PendingWrite {
                    due: at,
                    address,
                    args: vec![Arg::Bool(false)],
                });
            }
            EngineAction::PushState => self.push_state_bundle(),
        }
    }

    /// The one gated send. Manual commands and engine rolls both go through
    /// here, so the safety chain cannot drift between them. `announce` is for
    /// rolls: a manual check does not overwrite the avatar's display.
    fn engine_command(&mut self, command: Command, announce: bool) {
        if !self.armed {
            self.log
                .push(Level::Warn, "not armed — press p (or the switch) first");
            return;
        }

        let limit = self.config.safety.max_commands_per_minute.max(1) as usize;
        let cutoff = Instant::now() - Duration::from_secs(60);
        while self.sent_at.front().is_some_and(|at| *at < cutoff) {
            self.sent_at.pop_front();
        }

        // Why this roll will not reach PiShock, if it will not. Only dry run
        // still notifies: a rate-limited or cooling roll was never an event
        // the user needs told about twice.
        let refusal = if self.config.safety.dry_run {
            Some((
                "dry run — nothing sent (dry_run is on in Settings)".to_owned(),
                true,
            ))
        } else if let Some(left) = self.cooldown_left() {
            Some((format!("cooling down: {left}s left"), false))
        } else if self.sent_at.len() >= limit {
            Some((format!("rate limit: {limit} per minute"), false))
        } else {
            None
        };

        if let Some((reason, notify)) = refusal {
            if announce {
                // The avatar shows the roll, not the gate that stopped it: a
                // stale digit next to a fresh animation is what confuses.
                self.announce_roll(&command);
                self.log_command_at(Level::Warn, &command, &reason, false);
            } else {
                self.log.push(Level::Warn, reason);
            }
            if announce && notify && self.roll_was_clipped() {
                self.notify_beep("roll clamped by a safety limit (dry run)");
            }
            return;
        }

        match &self.pishock {
            PiShockState::Running(client) => {
                let sent = client.send(command.clone());
                if sent {
                    self.sent_at.push_back(Instant::now());
                }
                if announce {
                    self.announce_roll(&command);
                }
                if !sent {
                    self.log.push(Level::Error, "PiShock worker has gone away");
                }
            }
            PiShockState::Standby => {
                self.log.push(Level::Warn, "PiShock is not armed");
                if announce {
                    self.announce_roll(&command);
                }
            }
            PiShockState::Disabled(reason) => {
                self.log
                    .push(Level::Warn, format!("PiShock disabled: {reason}"));
                if announce {
                    self.announce_roll(&command);
                }
            }
            PiShockState::Failed(reason) => {
                self.log
                    .push(Level::Error, format!("PiShock failed: {reason}"));
                if announce {
                    self.announce_roll(&command);
                }
            }
        }

        // The beep has its own sender, so it still goes out when the armed
        // client is disabled: the clip is real either way.
        if announce && self.roll_was_clipped() {
            self.notify_beep("roll clamped by a safety limit");
        }
    }

    /// True when the roll just made had to be repaired or cut to be safe. The
    /// log already explains which; this is the beep's yes/no.
    fn roll_was_clipped(&self) -> bool {
        self.engine.effective_band().is_clipped() || self.engine.duration_clamped()
    }

    /// Tell the avatar what was rolled. The digit, the idle face and the
    /// gauge all read from these, which is why a roll shows up at all.
    fn announce_roll(&mut self, command: &Command) {
        self.config.history.last_gamba_val = command.intensity as i32;
        self.draft.history.last_gamba_val = self.config.history.last_gamba_val;
        self.last_roll = Some(LastRoll {
            op: Some(command.op),
            intensity: command.intensity,
            duration_secs: command.duration_secs,
            cooldown_secs: self.engine.cooldown_secs(),
        });
        let _ = self.send_param("randomnum", Arg::Float(command.intensity as f32 / 100.0));
        self.idle_face = self.engine.roll_face();
        self.face_rotated_at = Some(Instant::now());
        let _ = self.send_param("randomint", Arg::Int(self.idle_face));
    }

    /// Re-push the parameters the app owns, so the avatar's display cannot
    /// drift. This never sends `Nil`: a parameter with no authoritative value
    /// is left alone.
    ///
    /// The band and the duration are written as *effective* values: when a
    /// cap or a repair is in play, the avatar shows what will really happen
    /// rather than a number the bridge will not honour.
    fn push_state_bundle(&mut self) {
        if !matches!(self.link, LinkState::Running(_)) {
            return;
        }
        // The idle face rotates on its own timer, riding the push so an
        // untouched avatar still changes expression.
        let now = Instant::now();
        if self
            .face_rotated_at
            .is_none_or(|at| now.duration_since(at) >= FACE_INTERVAL)
        {
            self.idle_face = self.engine.roll_face();
            self.face_rotated_at = Some(now);
        }

        let band = self.engine.effective_band();
        let writes = vec![
            ("funtype", Arg::Int(self.engine.mode().as_int())),
            ("minroll", Arg::Float(band.lo as f32 / 100.0)),
            ("maxroll", Arg::Float(band.hi as f32 / 100.0)),
            (
                "duration",
                Arg::Float(self.engine.effective_duration() as f32 / 10.0),
            ),
            (
                "cooldownset",
                Arg::Float(self.engine.cooldown_secs() as f32 / 100.0),
            ),
            (
                "randomnum",
                Arg::Float(self.config.history.last_gamba_val as f32 / 100.0),
            ),
            ("randomint", Arg::Int(self.idle_face)),
            ("codeon", Arg::Bool(self.armed)),
        ];
        for (name, value) in writes {
            self.send_param(name, value);
        }
        // The collar is authoritative about its own power state; mirror it
        // only when it has said something.
        if let Some(Arg::Bool(on)) = self
            .params
            .iter()
            .find(|view| view.spec.name == "onoroff")
            .and_then(|view| view.value.clone())
        {
            let _ = self.send_param("onoroff", Arg::Bool(on));
        }
    }

    /// What the effective band is doing to the avatar's values, or `None` when
    /// it is using them as they are. The level tells the log how loud to be.
    fn band_note(&self) -> Option<(String, Level)> {
        let band = self.engine.effective_band();
        let cap = self.engine.hard_cap();
        match band.repair {
            Some(BandRepair::MinAboveMax) => {
                let capped = if band.hi < band.raw_max {
                    format!(" (hard_cap_percent {cap} %)")
                } else {
                    String::new()
                };
                Some((
                    format!(
                        "band conflict: minroll {} > maxroll {} — rolling {}–{} %{capped}",
                        band.raw_min, band.raw_max, band.lo, band.hi
                    ),
                    Level::Warn,
                ))
            }
            Some(BandRepair::MinAboveCap) => Some((
                format!(
                    "band empty: minroll {} % is above the {cap} % hard cap — rolling {}–{} %",
                    band.raw_min, band.lo, band.hi
                ),
                Level::Warn,
            )),
            None if band.hi < band.raw_max => Some((
                format!(
                    "band {}–{} % → {}–{} % (hard_cap_percent {cap} %)",
                    band.raw_min, band.raw_max, band.lo, band.hi
                ),
                Level::Info,
            )),
            None => None,
        }
    }

    fn duration_note(&self) -> Option<(String, Level)> {
        let raw = self.engine.duration();
        let effective = self.engine.effective_duration();
        (effective < raw).then(|| {
            (
                format!(
                    "duration {raw} s → {effective} s (max_duration_secs {} s)",
                    self.engine.max_duration()
                ),
                Level::Info,
            )
        })
    }

    /// Say what a safety limit is doing, once per change. This is the record a
    /// user reads later to explain a weaker roll or a shorter buzz.
    fn report_limits(&mut self) {
        let band = self.engine.effective_band();
        let key = (band.lo, band.hi, band.repair, band.is_clipped());
        if self.last_band != Some(key) {
            let restored = self.last_band.is_some_and(|last| last.3) && !key.3;
            self.last_band = Some(key);
            match self.band_note() {
                Some((text, level)) => self.log.push(level, text),
                None if restored => self.log.push(
                    Level::Info,
                    format!("band: {}–{} % (no longer clipped)", band.lo, band.hi),
                ),
                None => {}
            }
        }

        let effective = self.engine.effective_duration();
        let clamped = self.engine.duration_clamped();
        if self.last_duration != Some((effective, clamped)) {
            let restored = self.last_duration.is_some_and(|last| last.1) && !clamped;
            self.last_duration = Some((effective, clamped));
            match self.duration_note() {
                Some((text, level)) => self.log.push(level, text),
                None if restored => self.log.push(
                    Level::Info,
                    format!("duration: {effective} s (no longer capped)"),
                ),
                None => {}
            }
        }
    }

    /// Start, restart or drop the beep worker so it always matches the saved
    /// settings. Called at launch and after a save, which is also what clears
    /// a failure.
    fn sync_notifier(&mut self) {
        self.notifier = None;
        self.beep_in_flight = None;
        self.beep_failed = false;
        if !self.config.safety.notify_beep {
            return;
        }
        if self.config.account.username.trim().is_empty()
            || self.config.account.apikey.trim().is_empty()
            || self.config.account.code.trim().is_empty()
        {
            self.log.push(
                Level::Warn,
                "notify beeps are off: no username, API key or share code",
            );
            return;
        }
        match crate::pishock::notice::Notifier::spawn(&self.config) {
            Ok(notifier) => self.notifier = Some(notifier),
            Err(err) => self
                .log
                .push(Level::Warn, format!("notify beep worker: {err}")),
        }
    }

    /// One opt-in beep, next to the event that caused it. Not a timer: the
    /// caller only calls this for something that actually happened.
    fn notify_beep(&mut self, reason: &str) {
        if !self.config.safety.notify_beep || self.beep_failed {
            return;
        }
        if self
            .beep_in_flight
            .is_some_and(|at| at.elapsed() < NOTICE_TIMEOUT)
        {
            return;
        }
        if self
            .last_beep_at
            .is_some_and(|at| at.elapsed() < NOTICE_FLOOR)
        {
            return;
        }
        #[cfg(test)]
        self.beep_events.push(reason.to_owned());

        let Some(notifier) = &self.notifier else {
            return;
        };
        if !notifier.notice(reason) {
            return;
        }
        self.beep_in_flight = Some(Instant::now());
        self.last_beep_at = Some(Instant::now());
    }

    fn drain_beeps(&mut self) {
        let mut results = Vec::new();
        if let Some(notifier) = &self.notifier {
            while let Some(result) = notifier.try_recv() {
                results.push(result);
            }
        }
        for result in results {
            self.beep_in_flight = None;
            if result.ok {
                let detail = result.detail.trim();
                let suffix = if detail.is_empty() {
                    String::new()
                } else {
                    format!(" ({detail})")
                };
                self.log.push(
                    Level::Info,
                    format!("notify beep ✓ {}{suffix}", result.reason),
                );
            } else {
                self.beep_failed = true;
                self.log.push(
                    Level::Warn,
                    format!(
                        "notify beep ✗ {} — no more beeps until Settings are saved again",
                        result.detail
                    ),
                );
            }
        }
    }

    fn flush_pending(&mut self) {
        let now = Instant::now();
        let mut due = Vec::new();
        let mut still = Vec::new();
        for write in self.pending.drain(..) {
            if write.due <= now {
                due.push(write);
            } else {
                still.push(write);
            }
        }
        self.pending = still;

        for write in due {
            if let LinkState::Running(link) = &self.link {
                link.send(write.address, write.args);
            }
        }
    }

    fn drain_inbound(&mut self) {
        let mut events = Vec::new();
        if let LinkState::Running(link) = &self.link {
            while let Some(event) = link.try_recv() {
                events.push(event);
            }
        }
        for event in events {
            self.on_inbound(event);
        }
    }

    fn drain_shock(&mut self) {
        let mut events = Vec::new();
        if let PiShockState::Running(client) = &self.pishock {
            while let Some(event) = client.try_recv() {
                events.push(event);
            }
        }
        for event in events {
            self.on_shock_event(event);
        }
    }

    fn on_shock_event(&mut self, event: ShockEvent) {
        match event {
            ShockEvent::Connected { detail } => {
                self.pishock_detail = Some(detail.clone());
                self.log
                    .push(Level::Info, format!("PiShock online: {detail}"));
            }
            ShockEvent::Disconnected { reason } => {
                self.pishock_detail = None;
                self.log
                    .push(Level::Warn, format!("PiShock disconnected: {reason}"));
            }
            ShockEvent::Sent {
                op,
                intensity,
                duration_secs,
            } => {
                // No line yet: the acknowledgement turns this into one.
                if op == Op::Shock {
                    self.config.history.number_of_shocks += 1;
                    self.draft.history.number_of_shocks = self.config.history.number_of_shocks;
                }
                self.cooldown_until = self.next_cooldown();
                self.inflight.push_back(Command {
                    op,
                    intensity,
                    duration_secs,
                });
                if self.inflight.len() > 4 {
                    self.inflight.pop_front();
                }
            }
            ShockEvent::Ack { text, error } => match self.inflight.pop_front() {
                Some(command) => self.log_command(&command, &text, !error),
                None => {
                    let level = if error { Level::Error } else { Level::Info };
                    self.log.push(level, format!("PiShock: {text}"));
                }
            },
            ShockEvent::Message { text, error } => {
                // Heartbeat answers are not worth a line.
                if text.trim() == "PONG" {
                    return;
                }
                let level = if error { Level::Error } else { Level::Info };
                self.log.push(level, format!("PiShock: {text}"));
            }
            ShockEvent::Failed { reason } => {
                self.pishock_detail = None;
                match self.inflight.pop_front() {
                    Some(command) => self.log_command(&command, &reason, false),
                    None => self.log.push(Level::Error, format!("PiShock: {reason}")),
                }
            }
            ShockEvent::Unavailable { reason } => {
                self.pishock_detail = None;
                self.log.push(
                    Level::Error,
                    format!("PiShock offline: {reason} (press R to retry)"),
                );
                // Dropping the client also stops its worker.
                self.pishock = PiShockState::Failed(reason);
            }
        }
    }

    /// A deliberate check from the Tests page. It goes through the same gates
    /// as a roll, but never overwrites the avatar's display: the values here
    /// are fixed on purpose.
    fn manual_command(&mut self, op: Op) {
        let intensity = 1.min(self.config.safety.hard_cap_percent.max(1) as u8);
        let command = Command {
            op,
            intensity,
            duration_secs: 1,
        };
        self.engine_command(command, false);
    }

    pub fn shock_health(&self) -> ShockHealth {
        match &self.pishock {
            PiShockState::Running(_) if self.pishock_detail.is_some() => ShockHealth::Online,
            PiShockState::Running(_) => ShockHealth::Connecting,
            PiShockState::Standby | PiShockState::Disabled(_) => ShockHealth::Off,
            PiShockState::Failed(_) => ShockHealth::Failed,
        }
    }

    fn next_cooldown(&self) -> Option<Instant> {
        let seconds = self.engine.cooldown_secs();
        (seconds > 0).then(|| Instant::now() + Duration::from_secs(seconds))
    }

    pub fn cooldown_left(&self) -> Option<u64> {
        self.cooldown_until
            .filter(|until| *until > Instant::now())
            .map(|until| until.duration_since(Instant::now()).as_secs() + 1)
    }

    /// One coloured line per command: mode, intensity, duration, result.
    fn log_command(&mut self, command: &Command, outcome: &str, ok: bool) {
        let level = if ok { Level::Info } else { Level::Error };
        self.log_command_at(level, command, outcome, ok);
    }

    /// The same line at a chosen level. A roll that a gate stopped is not an
    /// API error, so it gets a warning rather than red.
    fn log_command_at(&mut self, level: Level, command: &Command, outcome: &str, ok: bool) {
        let mode_colour = match command.op {
            Op::Shock => Color::LightRed,
            Op::Vibrate => Color::LightCyan,
            Op::Beep => Color::LightBlue,
        };
        let cooldown = self.engine.cooldown_secs();

        // One cell wide on purpose: ratatui's crossterm backend advances the
        // cursor by one column per printed cell, so a two-cell glyph at the
        // start of a line that scrolls leaves stale characters behind in the
        // row above it. `*` cannot do that.
        let spans = vec![
            LogSpan::new("* ", Some(Color::Yellow)),
            LogSpan::new(command.op.label(), Some(mode_colour)),
            LogSpan::new(format!(" {}%", command.intensity), Some(Color::Yellow)),
            LogSpan::new("  ⏱︎ ", Some(Color::DarkGray)),
            LogSpan::new(format!("{}s", command.duration_secs), None),
            LogSpan::new(
                if ok { "  ✓ " } else { "  ✗ " },
                Some(if ok { Color::Green } else { Color::Red }),
            ),
            LogSpan::new(outcome.to_owned(), None),
            LogSpan::new(format!("  ⟳ {cooldown}s"), Some(Color::DarkGray)),
        ];
        self.log.push_spans(level, spans);
    }

    fn on_inbound(&mut self, event: Inbound) {
        match event {
            Inbound::Message { address, args, at } => {
                self.link_status.rx += 1;
                self.link_status.last_rx = Some(at);
                self.on_osc(&address, args, at);
            }
            Inbound::Error { text } => {
                self.link_status.errors += 1;
                self.log.push(Level::Error, text);
                self.notice(
                    "OSC error — see the log for the socket failure",
                    BannerTone::Warn,
                );
            }
            Inbound::Sent { address, ok } => {
                if ok {
                    self.link_status.tx += 1;
                } else {
                    self.link_status.errors += 1;
                    self.log
                        .push(Level::Error, format!("could not send {address}"));
                    self.notice("OSC send failed — see the log", BannerTone::Warn);
                }
            }
        }
    }

    fn on_osc(&mut self, address: &str, args: Vec<Arg>, at: Instant) {
        let Some(name) = params::name_from_address(&self.config.osc.prefix, address) else {
            return;
        };

        let Some(first) = args.first() else {
            return;
        };

        // Touch points are counted before the table lookup: a V2 collar may
        // expose TouchPoint_1 and up, which this asset does not name.
        if name.starts_with("TouchPoint_") {
            self.record_touch(first.as_bool().unwrap_or(false), at);
        }
        // The collar's power state gates every engine roll.
        if name == "onoroff" {
            self.engine.set_powered(first.as_bool().unwrap_or(true));
        }

        let Some(spec) = params::find(name) else {
            if !name.starts_with("TouchPoint_") && self.seen_unknown.insert(name.to_owned()) {
                self.log
                    .push(Level::Warn, format!("unmapped parameter {name}"));
            }
            return;
        };

        let value = match spec.kind {
            Kind::Bool => first.as_bool().map(Arg::Bool),
            Kind::Int => first.as_i32().map(Arg::Int),
            Kind::Float => first.as_f32().map(Arg::Float),
        };

        let Some(value) = value else {
            return;
        };

        self.absorb(name, &value);

        if let Some(view) = self
            .params
            .iter_mut()
            .find(|view| view.spec.name == spec.name)
        {
            view.value = Some(value);
            view.changed_at = Some(at);
        }
    }

    /// The avatar's own values are the ones that count: they replace the
    /// historical band the engine started with.
    fn absorb(&mut self, name: &str, value: &Arg) {
        match (name, value) {
            ("funtype", Arg::Int(raw)) => {
                let mode = Mode::from_int(*raw);
                if mode != self.engine.mode() {
                    self.engine.set_mode(mode);
                    self.log.push(
                        Level::Info,
                        format!("mode: {} (funtype {})", mode.label(), mode.as_int()),
                    );
                }
            }
            ("minroll", Arg::Float(radial)) => {
                self.engine.set_min_roll((radial * 100.0).round() as i32);
            }
            ("maxroll", Arg::Float(radial)) => {
                self.engine.set_max_roll((radial * 100.0).round() as i32);
            }
            ("duration", Arg::Float(radial)) => {
                self.engine.set_duration(
                    (radial * 10.0)
                        .round()
                        .clamp(1.0, crate::config::MAX_DURATION_SECS as f32)
                        as i32,
                );
            }
            ("cooldownset", Arg::Float(radial)) => {
                self.engine.set_cooldown((radial * 100.0).round() as i32);
            }
            _ => {}
        }
        // A radial can put the band or the duration in conflict with a cap;
        // say so once per change, not once per push.
        if matches!(name, "minroll" | "maxroll" | "duration") {
            self.report_limits();
        }
    }

    fn record_touch(&mut self, pressed: bool, at: Instant) {
        // Our own simulated pokes are swallowed before the engine sees them:
        // the Tests page must never turn an OSC write into a PiShock command.
        if let Some(sent) = self.echo_guard
            && sent.elapsed() < ECHO_WINDOW
        {
            return;
        }

        if pressed && !self.armed {
            self.log.push(
                Level::Info,
                "poke ignored: bridge is not armed (gates closed)",
            );
            // The gate close and the poke can cross on the wire, so the asset
            // may already have latched its cooldown face. Release it.
            self.release_cooldown_face();
            // The one PiShock send allowed while disarmed, and only for a poke
            // that would really have rolled: idle mode never sends anything.
            if self.engine.mode() != Mode::Idle {
                self.notify_beep("poke while not armed");
            }
        }

        // Only real contact reaches the engine.
        self.engine.on_touch(pressed, at);

        if pressed {
            self.pokes += 1;
            self.last_poke = Some(at);
            self.capture.up_at = Some(at);
            if self.capture.active {
                self.capture.rises += 1;
                let count = self.capture.rises;
                self.log.push(Level::Info, format!("poke {count}"));
            }
        } else {
            if self.capture.active {
                self.capture.falls += 1;
            }
            if let Some(up) = self.capture.up_at.take() {
                let width = at.duration_since(up);
                self.capture.last_width = Some(width);
                if self.capture.active {
                    self.log.push(
                        Level::Info,
                        format!("release after {} ms", width.as_millis()),
                    );
                }
            }
        }
    }

    fn send_param(&mut self, name: &str, value: Arg) -> bool {
        let address = params::address(&self.config.osc.prefix, name);
        match &self.link {
            LinkState::Running(link) => {
                let sent = link.send(address, vec![value.clone()]);
                // The table shows what the avatar now holds, whoever wrote it.
                if sent
                    && let Some(view) = self.params.iter_mut().find(|view| view.spec.name == name)
                {
                    view.value = Some(value);
                    view.changed_at = Some(Instant::now());
                }
                sent
            }
            LinkState::Disabled => {
                self.log.push(Level::Warn, "OSC is disabled (--no-osc)");
                false
            }
            LinkState::Failed(err) => {
                self.log
                    .push(Level::Error, format!("OSC unavailable: {err}"));
                false
            }
        }
    }

    pub fn link_health(&self) -> LinkHealth {
        match &self.link {
            LinkState::Disabled => LinkHealth::Disabled,
            LinkState::Failed(_) => LinkHealth::Failed,
            LinkState::Running(_) => match self.link_status.last_rx {
                Some(at) if at.elapsed() < Duration::from_secs(2) => LinkHealth::Live,
                Some(_) => LinkHealth::Idle,
                None => LinkHealth::Waiting,
            },
        }
    }

    pub fn on_key(&mut self, key: KeyEvent) {
        // Raw mode turns Ctrl-C into a key event rather than a signal.
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            self.request_quit();
            return;
        }

        if self.quit_prompt.is_some() {
            self.on_prompt_key(key);
            return;
        }
        if self.leave_prompt.is_some() {
            self.on_leave_key(key);
            return;
        }

        // Ctrl+S commits whatever is open and saves. Plain `s` no longer
        // saves: a stray key must not write the config.
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('s') {
            self.commit_active_edit();
            self.save();
            return;
        }

        if self.editing.is_some() {
            self.on_editor_key(key);
            return;
        }
        if self.value_edit.is_some() {
            self.on_value_edit_key(key);
            return;
        }

        match key.code {
            KeyCode::Char('q') | KeyCode::Esc => self.request_quit(),
            KeyCode::Tab => self.go_to_page(self.page.next()),
            KeyCode::Char('1') => self.go_to_page(Page::Status),
            KeyCode::Char('2') => self.go_to_page(Page::Settings),
            KeyCode::Char('3') => self.go_to_page(Page::Tests),
            KeyCode::Char('j') | KeyCode::Down => self.move_cursor(1),
            KeyCode::Char('k') | KeyCode::Up => self.move_cursor(-1),
            KeyCode::Char(' ') => self.activate_space(),
            KeyCode::Enter => self.confirm(),
            KeyCode::Right | KeyCode::Char('l') => self.activate(1),
            KeyCode::Left | KeyCode::Char('h') => self.activate(-1),
            KeyCode::Char('p') => self.toggle_armed(),
            KeyCode::Char('r') => self.reload(),
            KeyCode::Char('v') => self.toggle_verbose(),
            KeyCode::PageUp if self.page == Page::Status => self.log.scroll_by(5),
            KeyCode::PageDown if self.page == Page::Status => self.log.scroll_by(-5),
            KeyCode::Home if self.page == Page::Status => self.log.scroll_to_top(),
            KeyCode::End if self.page == Page::Status => self.log.scroll_to_bottom(),
            KeyCode::Char('[') => self.banner_page = self.banner_page.saturating_sub(1),
            KeyCode::Char(']') => self.banner_page = self.banner_page.saturating_add(1),
            KeyCode::Char('R') => self.restart_pishock(),
            _ => {}
        }
    }

    /// Switch pages, stopping at a confirmation when Settings has unsaved
    /// changes. The page only changes once the prompt is answered.
    fn go_to_page(&mut self, page: Page) {
        if page == self.page {
            return;
        }
        if self.page == Page::Settings && self.is_dirty() {
            self.leave_prompt = Some(page);
            return;
        }
        self.page = page;
    }

    fn on_leave_key(&mut self, key: KeyEvent) {
        let Some(target) = self.leave_prompt else {
            return;
        };

        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('s') {
            self.save();
            if !self.is_dirty() {
                self.leave_prompt = None;
                self.page = target;
            } else {
                self.log
                    .push(Level::Warn, "still unsaved; fix the error or discard");
            }
            return;
        }

        match key.code {
            KeyCode::Char('d') => {
                self.draft = self.config.clone();
                self.leave_prompt = None;
                self.page = target;
                self.log.push(Level::Info, "discarded unsaved settings");
            }
            KeyCode::Esc | KeyCode::Char('n') | KeyCode::Char('q') => {
                self.leave_prompt = None;
                self.log.push(Level::Info, "stayed on settings");
            }
            _ => {}
        }
    }

    /// Which settings differ from what is on disk, as `field: old -> new`.
    pub fn changed_settings(&self) -> Vec<String> {
        Field::ALL
            .iter()
            // History tracks the session as it runs; it is not a change the
            // user made, so it never blocks a quit or dirties the config.
            .filter(|field| !field.is_historical())
            .filter_map(|field| {
                let before = field.raw(&self.saved);
                let after = field.raw(&self.draft);
                (before != after).then(|| {
                    format!(
                        "{}: {} -> {}",
                        field.label(),
                        field.value(&self.saved),
                        field.value(&self.draft)
                    )
                })
            })
            .collect()
    }

    pub fn is_dirty(&self) -> bool {
        !self.changed_settings().is_empty()
    }

    fn request_quit(&mut self) {
        // Always confirm: a stray keypress must not close the bridge.
        // An empty list means "nothing unsaved", which the prompt words
        // differently.
        self.leave_prompt = None;
        self.quit_prompt = Some(self.changed_settings());
    }

    fn on_prompt_key(&mut self, key: KeyEvent) {
        let dirty = self.is_dirty();

        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('s') {
            if dirty {
                self.save();
                if !self.is_dirty() {
                    self.quit_prompt = None;
                    self.quit = true;
                } else {
                    self.log
                        .push(Level::Warn, "still unsaved; fix the error or discard");
                }
            } else {
                self.quit_prompt = None;
                self.quit = true;
            }
            return;
        }

        match key.code {
            KeyCode::Char('d') | KeyCode::Char('y') => {
                if dirty {
                    self.log.push(Level::Warn, "closing without saving changes");
                }
                self.quit_prompt = None;
                self.quit = true;
            }
            // A second `q`, or Enter, confirms a clean close.
            KeyCode::Char('q') | KeyCode::Enter if !dirty => {
                self.quit_prompt = None;
                self.quit = true;
            }
            KeyCode::Esc | KeyCode::Char('n') | KeyCode::Char('q') => {
                self.quit_prompt = None;
                self.log.push(Level::Info, "close cancelled");
            }
            KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.quit_prompt = None;
                self.log.push(Level::Info, "close cancelled");
            }
            _ => {}
        }
    }

    pub fn on_mouse(&mut self, mouse: MouseEvent, area: ratatui::layout::Rect) {
        match mouse.kind {
            MouseEventKind::Down(MouseButton::Left) => self.click(mouse.column, mouse.row, area),
            MouseEventKind::ScrollUp => self.scroll(1, mouse.column, mouse.row, area),
            MouseEventKind::ScrollDown => self.scroll(-1, mouse.column, mouse.row, area),
            _ => {}
        }
    }

    fn click(&mut self, x: u16, y: u16, area: ratatui::layout::Rect) {
        // A click never dismisses a modal or abandons an edit.
        if self.quit_prompt.is_some()
            || self.leave_prompt.is_some()
            || self.editing.is_some()
            || self.value_edit.is_some()
        {
            return;
        }

        let (_, _, body_area, footer) = crate::ui::frame_regions(area, self.banners().len());

        for (page, rect) in crate::ui::tab_rects(footer) {
            if crate::ui::hit(rect, x, y) {
                self.go_to_page(page);
                return;
            }
        }

        match self.page {
            Page::Status => {
                if let Some(rect) = crate::ui::power_switch_rect(area, self.banners().len())
                    && crate::ui::hit(rect, x, y)
                {
                    self.toggle_armed();
                    return;
                }
                // The table only exists in debug live; a click on the
                // dashboard must not move an invisible cursor.
                if self.log.verbose() {
                    return;
                }
                let (_, params, _) = crate::ui::status_regions(body_area, true);
                let body = crate::ui::table_body(params);
                if crate::ui::hit(body, x, y) {
                    let row =
                        crate::ui::table_offset(self.param_cursor, params) + (y - body.y) as usize;
                    if row < self.params.len() {
                        self.param_cursor = row;
                    }
                }
            }
            Page::Settings => {
                let (table, _) = crate::ui::settings_regions(body_area);
                let body = crate::ui::table_body(table);
                if crate::ui::hit(body, x, y) {
                    let row = crate::ui::table_offset(self.cursor, table) + (y - body.y) as usize;
                    if row < Field::ALL.len() {
                        if row == self.cursor {
                            // Second click on the same row acts on it.
                            self.begin_edit();
                        } else {
                            self.cursor = row;
                        }
                    }
                }
            }
            Page::Tests => {
                let (table, _) = crate::ui::tests_regions(body_area);
                let body = crate::ui::table_body(table);
                if crate::ui::hit(body, x, y) {
                    let row =
                        crate::ui::table_offset(self.test_cursor, table) + (y - body.y) as usize;
                    if row < TestAction::ALL.len() {
                        if row == self.test_cursor {
                            self.run_test(TestAction::ALL[row]);
                        } else {
                            self.test_cursor = row;
                        }
                    }
                }
            }
        }
    }

    fn scroll(&mut self, direction: i32, x: u16, y: u16, area: ratatui::layout::Rect) {
        // `direction` is +1 for up (older/back) and -1 for down.
        let (_, _, body_area, _) = crate::ui::frame_regions(area, self.banners().len());

        match self.page {
            Page::Status => {
                if !self.log.verbose() {
                    let (_, params, _) = crate::ui::status_regions(body_area, true);
                    if crate::ui::hit(crate::ui::table_body(params), x, y) {
                        let last = self.params.len().saturating_sub(1) as i32;
                        self.param_cursor =
                            (self.param_cursor as i32 - direction).clamp(0, last) as usize;
                        return;
                    }
                }
                self.log.scroll_by(direction * 3);
            }
            Page::Settings => {
                let last = Field::ALL.len().saturating_sub(1) as i32;
                self.cursor = (self.cursor as i32 - direction).clamp(0, last) as usize;
            }
            Page::Tests => {
                let last = TestAction::ALL.len().saturating_sub(1) as i32;
                self.test_cursor = (self.test_cursor as i32 - direction).clamp(0, last) as usize;
            }
        }
    }

    fn toggle_verbose(&mut self) {
        let verbose = !self.log.verbose();
        self.log.set_verbose(verbose);
        if verbose {
            self.log.push(Level::Info, "log: verbose");
        } else {
            self.log.push(Level::Warn, "log: warnings and errors only");
        }
    }

    /// Raise a transient test banner. Repeating the same text refreshes the
    /// existing notice instead of stacking duplicates.
    fn notice(&mut self, text: impl Into<String>, tone: BannerTone) {
        let text = text.into();
        let expires = Instant::now() + NOTICE_TTL;
        if let Some(existing) = self.notices.iter_mut().find(|notice| notice.text == text) {
            existing.expires = expires;
            existing.tone = tone;
        } else {
            self.notices.push(Notice {
                text,
                tone,
                expires,
            });
        }
    }

    pub fn banners(&self) -> Vec<Banner> {
        let now = Instant::now();
        let mut banners: Vec<Banner> = self
            .notices
            .iter()
            .filter(|notice| notice.expires > now)
            .map(|notice| Banner {
                text: notice.text.clone(),
                tone: notice.tone,
            })
            .collect();

        if self.page == Page::Settings && self.is_dirty() {
            banners.push(Banner {
                text: "unsaved settings — Ctrl+S saves and applies them; not live yet".into(),
                tone: BannerTone::Warn,
            });
        }

        match &self.pishock {
            PiShockState::Failed(reason) => banners.push(Banner {
                text: format!("PiShock offline — {reason}. Press R to reconnect."),
                tone: BannerTone::Warn,
            }),
            PiShockState::Disabled(reason) => banners.push(Banner {
                text: format!("PiShock is off — {reason}."),
                tone: BannerTone::Info,
            }),
            PiShockState::Standby | PiShockState::Running(_) => {}
        }

        if self.config.account.name != crate::config::DEFAULT_NAME
            && self.config.safety.warn_name_override
        {
            banners.push(Banner {
                text: format!(
                    "name is {:?}, not {:?} — may not work as intended. Turn off warn_name_override to acknowledge.",
                    self.config.account.name,
                    crate::config::DEFAULT_NAME
                ),
                tone: BannerTone::Info,
            });
        }

        banners
    }

    fn begin_edit(&mut self) {
        let field = Field::ALL[self.cursor.min(Field::ALL.len() - 1)];
        if field.is_historical() {
            self.log.push(
                Level::Info,
                format!(
                    "{} is historical — it records the last session and cannot be changed here",
                    field.label()
                ),
            );
            return;
        }
        if field.kind() == FieldKind::Text {
            let buffer = field.raw(&self.draft);
            self.log.push(
                Level::Info,
                format!(
                    "editing {} — enter applies, esc cancels{}",
                    field.label(),
                    if field.is_secret() {
                        ", first key starts a new value"
                    } else {
                        ""
                    }
                ),
            );
            self.editing = Some(Editor {
                field,
                original: buffer.clone(),
                buffer,
                replacement: false,
            });
        } else {
            self.value_edit = Some(ValueEditor {
                field,
                before: self.draft.clone(),
            });
            self.log.push(
                Level::Info,
                format!(
                    "editing {} — left/right change, enter applies, esc cancels",
                    field.label()
                ),
            );
        }
    }

    /// Commit a text edit, or leave a value edit where it already is. Called
    /// by Enter and by Ctrl+S.
    fn commit_active_edit(&mut self) {
        if self.editing.is_some() {
            self.commit_editor();
        }
        if let Some(editor) = self.value_edit.take() {
            self.log.push(
                Level::Info,
                format!(
                    "{} = {} (pending save)",
                    editor.field.label(),
                    editor.field.value(&self.draft)
                ),
            );
        }
    }

    fn commit_editor(&mut self) {
        let Some(editor) = self.editing.take() else {
            return;
        };
        let value = editor.buffer.trim().to_owned();
        // An unchanged secret keeps the stored key: the masked display is
        // never a value that can overwrite the real one. A saved secret is
        // only replaced after a keypress cleared it.
        let unchanged = if editor.field.is_secret() {
            !editor.replacement
        } else {
            value == editor.original.trim()
        };
        if unchanged {
            self.log
                .push(Level::Info, format!("{} unchanged", editor.field.label()));
            return;
        }
        editor.field.set_text(&mut self.draft, value);
        self.log.push(
            Level::Info,
            format!(
                "{} = {} (pending save)",
                editor.field.label(),
                editor.field.value(&self.draft)
            ),
        );
        if editor.field.is_secret() {
            self.log.push(
                Level::Info,
                "Ctrl+S applies it; R reconnects with the new credentials",
            );
        }
    }

    fn on_editor_key(&mut self, key: KeyEvent) {
        let mut commit = false;
        let mut cancel = false;

        if let Some(editor) = self.editing.as_mut() {
            match key.code {
                KeyCode::Enter => commit = true,
                KeyCode::Esc => cancel = true,
                KeyCode::Backspace => {
                    if editor.field.is_secret() && !editor.replacement {
                        editor.buffer.clear();
                        editor.replacement = true;
                    } else {
                        editor.buffer.pop();
                    }
                }
                KeyCode::Char(character) => {
                    if editor.field.is_secret() && !editor.replacement {
                        editor.buffer.clear();
                        editor.replacement = true;
                    }
                    editor.buffer.push(character);
                }
                _ => {}
            }
        }

        if cancel {
            self.editing = None;
            self.log.push(Level::Info, "edit cancelled");
        } else if commit {
            self.commit_editor();
        }
    }

    fn on_value_edit_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Enter => {
                if let Some(editor) = self.value_edit.take() {
                    self.log.push(
                        Level::Info,
                        format!(
                            "{} = {} (pending save)",
                            editor.field.label(),
                            editor.field.value(&self.draft)
                        ),
                    );
                }
            }
            KeyCode::Esc => {
                if let Some(editor) = self.value_edit.take() {
                    editor.field.copy_from(&editor.before, &mut self.draft);
                    self.log.push(Level::Info, "edit cancelled");
                }
            }
            KeyCode::Right | KeyCode::Char('l') => self.adjust_value(1),
            KeyCode::Left | KeyCode::Char('h') => self.adjust_value(-1),
            _ => {}
        }
    }

    fn adjust_value(&mut self, direction: i32) {
        let Some(editor) = self.value_edit.as_ref() else {
            return;
        };
        let field = editor.field;
        let before = field.raw(&self.draft);
        if field.adjust(&mut self.draft, direction) {
            let after = field.raw(&self.draft);
            if before != after {
                self.log.push(
                    Level::Info,
                    format!("{} = {} (pending save)", field.label(), after),
                );
            }
        }
    }

    /// The power switch. Opening it starts the PiShock client and tells the
    /// avatar the companion is alive; closing it stops everything pending.
    pub fn set_armed(&mut self, armed: bool) {
        if self.armed == armed {
            return;
        }
        self.armed = armed;
        self.engine.set_armed(armed);

        if armed {
            self.log.push(
                Level::Info,
                format!("power on — armed in {} mode", self.mode_name()),
            );
            // Opens `codeon` on the avatar and seeds its display at once.
            self.push_state_bundle();
            if !matches!(self.pishock, PiShockState::Running(_)) {
                self.restart_pishock();
            }
        } else {
            self.engine.cancel_pending();
            self.log
                .push(Level::Warn, "power off — disarmed, nothing will fire");
            // Closes `codeon`, which gates every reaction on the avatar.
            self.push_state_bundle();
            // Disarming drops the scheduled cooldown clear; without this the
            // asset would sit on its cooldown face until the next roll.
            self.release_cooldown_face();
            self.gate_closed_at = Some(Instant::now());
            if matches!(self.pishock, PiShockState::Running(_)) {
                self.pishock = PiShockState::Standby;
                self.pishock_detail = None;
                self.log.push(Level::Info, "PiShock connection closed");
            }
        }
    }

    pub fn toggle_armed(&mut self) {
        self.set_armed(!self.armed);
    }

    /// Leave the avatar's gates closed on the way out. A stale `codeon = true`
    /// would keep the collar's animations awake with nothing behind them.
    pub fn shutdown(&mut self) {
        if self.armed {
            self.set_armed(false);
        }
        let _ = self.send_param("cooldownbool", Arg::Bool(false));
    }

    pub fn restart_pishock(&mut self) {
        if !self.armed {
            self.log
                .push(Level::Warn, "not armed — press p (or the switch) first");
            return;
        }
        self.pishock_detail = None;
        match crate::pishock::spawn(&self.config) {
            Ok(client) => {
                self.pishock = PiShockState::Running(client);
                self.log.push(
                    Level::Info,
                    format!(
                        "PiShock restarted ({})",
                        self.config.pishock.transport.label()
                    ),
                );
            }
            Err(crate::pishock::StartError::Disabled(reason)) => {
                self.pishock = PiShockState::Disabled(reason.clone());
                self.log
                    .push(Level::Warn, format!("PiShock disabled: {reason}"));
            }
            Err(crate::pishock::StartError::Failed(reason)) => {
                self.pishock = PiShockState::Failed(reason.clone());
                self.log
                    .push(Level::Error, format!("PiShock failed: {reason}"));
            }
        }
    }

    /// Space opens the same editor Enter does. Values are never changed by a
    /// stray keypress from the table.
    fn activate_space(&mut self) {
        match self.page {
            Page::Settings => self.begin_edit(),
            Page::Tests => self.adjust_test(1),
            Page::Status => {}
        }
    }

    fn activate(&mut self, direction: i32) {
        match self.page {
            // Values only change inside their inline editor.
            Page::Settings => {}
            Page::Tests => self.adjust_test(direction),
            Page::Status => {}
        }
    }

    fn confirm(&mut self) {
        match self.page {
            Page::Tests => self.run_selected_test(),
            Page::Settings => self.begin_edit(),
            Page::Status => {}
        }
    }

    fn move_cursor(&mut self, delta: i32) {
        match self.page {
            Page::Settings => {
                let last = Field::ALL.len() as i32 - 1;
                self.cursor = (self.cursor as i32 + delta).clamp(0, last) as usize;
            }
            Page::Status => {
                let last = self.params.len() as i32 - 1;
                self.param_cursor = (self.param_cursor as i32 + delta).clamp(0, last) as usize;
            }
            Page::Tests => {
                let last = TestAction::ALL.len() as i32 - 1;
                self.test_cursor = (self.test_cursor as i32 + delta).clamp(0, last) as usize;
            }
        }
    }

    fn adjust_test(&mut self, direction: i32) {
        let action = TestAction::ALL[self.test_cursor.min(TestAction::ALL.len() - 1)];
        if action == TestAction::SendRandomnum {
            let last = TEST_VALUES.len() as i32 - 1;
            self.test_value = (self.test_value as i32 + direction).clamp(0, last) as usize;
            self.log.push(
                Level::Info,
                format!("test value {:.2}", TEST_VALUES[self.test_value]),
            );
        }
    }

    fn run_selected_test(&mut self) {
        let action = TestAction::ALL[self.test_cursor.min(TestAction::ALL.len() - 1)];
        self.run_test(action);
    }

    /// What an OSC test needs before it can run. Capture is the only action
    /// that needs a live inbound stream; the writes only need the socket.
    fn osc_test_gate(&self, action: TestAction) -> Result<(), String> {
        if action == TestAction::Capture && self.capture.active {
            return Ok(());
        }
        match &self.link {
            LinkState::Disabled => Err("OSC is disabled (--no-osc) — no OSC test can run".into()),
            LinkState::Failed(err) => Err(format!("OSC is unavailable — {err}")),
            LinkState::Running(_) => {
                if action == TestAction::Capture && self.link_health() != LinkHealth::Live {
                    Err("OSC is not live — start VRChat with OSC enabled, then try again".into())
                } else {
                    Ok(())
                }
            }
        }
    }

    fn osc_send_failed(&mut self) {
        self.notice(
            "OSC send failed — see the log for the socket error",
            BannerTone::Warn,
        );
    }

    pub fn run_test(&mut self, action: TestAction) {
        if action.target() == TestTarget::PiShock && !self.armed {
            self.notice(
                "Armed mode is required for a PiShock test — press p or click the power switch.",
                BannerTone::Info,
            );
            self.log
                .push(Level::Warn, "PiShock test blocked: the bridge is not armed");
            return;
        }
        if action.target() == TestTarget::Osc
            && let Err(reason) = self.osc_test_gate(action)
        {
            self.notice(reason.clone(), BannerTone::Warn);
            self.log.push(Level::Warn, reason);
            return;
        }

        match action {
            TestAction::Capture => {
                if self.capture.active {
                    self.capture.stop();
                    let rises = self.capture.rises;
                    let width = match self.capture.last_width {
                        Some(width) => format!(", last width {} ms", width.as_millis()),
                        None => ", no release seen".to_owned(),
                    };
                    self.log.push(
                        Level::Info,
                        format!(
                            "capture stopped: {rises} rises, {} falls{width}",
                            self.capture.falls
                        ),
                    );
                    if rises == 0 {
                        self.notice(
                            "capture saw no pokes — check that OSC is live and the avatar is loaded",
                            BannerTone::Warn,
                        );
                    }
                } else {
                    self.capture.start();
                    self.log
                        .push(Level::Info, "capture started: poke the collar 20 times");
                }
            }
            TestAction::SimulatePoke => {
                self.echo_guard = Some(Instant::now());
                if self.send_param("TouchPoint_0", Arg::Bool(true)) {
                    self.log
                        .push(Level::Info, "wrote TouchPoint_0 = true (simulated poke)");
                    let address = params::address(&self.config.osc.prefix, "TouchPoint_0");
                    self.pending.push(PendingWrite {
                        due: Instant::now() + Duration::from_millis(150),
                        address,
                        args: vec![Arg::Bool(false)],
                    });
                } else {
                    self.osc_send_failed();
                }
            }
            TestAction::SendRandomnum => {
                let value = TEST_VALUES[self.test_value.min(TEST_VALUES.len() - 1)];
                if self.send_param("randomnum", Arg::Float(value)) {
                    self.config.history.last_gamba_val = (value * 100.0).round() as i32;
                    self.draft.history.last_gamba_val = self.config.history.last_gamba_val;
                    self.log.push(
                        Level::Info,
                        format!("wrote randomnum = {value:.2} ({:.0} %)", value * 100.0),
                    );
                } else {
                    self.osc_send_failed();
                }
            }
            TestAction::ClearCooldown => {
                if self.send_param("cooldownbool", Arg::Bool(false)) {
                    self.log.push(Level::Info, "wrote cooldownbool = false");
                } else {
                    self.osc_send_failed();
                }
            }
            TestAction::Beep | TestAction::Vibrate | TestAction::Shock => {
                if self.config.safety.dry_run {
                    self.notice(
                        "dry run is on — no PiShock command will be sent",
                        BannerTone::Warn,
                    );
                }
                let op = match action {
                    TestAction::Beep => Op::Beep,
                    TestAction::Vibrate => Op::Vibrate,
                    _ => Op::Shock,
                };
                self.manual_command(op);
            }
        }
    }

    /// The engine's gates follow the saved config. This is deliberately called
    /// on save, not on every edit: the Settings page stages changes.
    fn sync_engine(&mut self) {
        self.engine.set_armed(self.armed);
        self.engine.set_swap(self.config.safety.swap_modes);
        self.engine
            .set_hard_cap(self.config.safety.hard_cap_percent);
        self.engine
            .set_max_duration(self.config.safety.max_duration_secs);
        self.engine
            .set_require_power(self.config.safety.require_power);
        // A saved cap can change the effective band without any OSC traffic.
        self.report_limits();
    }

    /// Make the saved settings the live ones, without touching the power
    /// switch. A credential or transport change re-opens PiShock only if the
    /// bridge was already armed.
    fn apply_saved_settings(&mut self, before: &Config) {
        self.sync_engine();
        // Rebuilds the beep worker from the saved values and clears a beep
        // failure, so re-saving is the documented retry.
        self.sync_notifier();
        let connection_changed =
            before.account != self.config.account || before.pishock != self.config.pishock;
        if connection_changed && self.armed {
            self.restart_pishock();
        }
    }

    pub fn save(&mut self) {
        // A roll may have updated the counters since the draft was last
        // touched; the live history always wins.
        self.draft.history = self.config.history.clone();
        let before = self.config.clone();
        match self.draft.save(&self.config_path) {
            Ok(()) => {
                self.config = self.draft.clone();
                self.saved = self.config.clone();
                self.draft = self.config.clone();
                self.saved_at = Some(Instant::now());
                self.apply_saved_settings(&before);
                self.log
                    .push(Level::Info, format!("saved {}", self.config_path.display()));
                for problem in self.config.validate() {
                    let level = match problem.severity {
                        Severity::Warn => Level::Warn,
                        Severity::Error => Level::Error,
                    };
                    self.log.push(level, problem.message);
                }
            }
            Err(err) => self.log.push(Level::Error, format!("save failed: {err:#}")),
        }
    }

    fn reload(&mut self) {
        match Config::load(&self.config_path) {
            Ok(config) => {
                self.config = config.clone();
                self.saved = config.clone();
                self.draft = config;
                self.log.push(Level::Info, "config reloaded from disk");
                self.sync_engine();
                self.sync_notifier();
            }
            Err(err) => self
                .log
                .push(Level::Error, format!("reload failed: {err:#}")),
        }
    }

    pub fn poll_interval(&self) -> Duration {
        // The armed animation wants a livelier clock; idle stays cheap.
        if self.armed {
            Duration::from_millis(100)
        } else {
            Duration::from_millis(250)
        }
    }

    pub fn mode_name(&self) -> &'static str {
        self.engine.mode().label()
    }

    /// The ranges and counters the status page's dashboard and last-roll bars
    /// draw. The band and the duration are the *effective* ones: what a roll
    /// would honour right now, caps included.
    pub fn live(&self) -> LiveView {
        let band = self.engine.effective_band();
        let cutoff = Instant::now() - Duration::from_secs(60);
        LiveView {
            band: (band.lo, band.hi),
            cap: self.engine.hard_cap(),
            duration: (1, self.engine.effective_duration()),
            duration_cap: self.engine.max_duration(),
            cooldown: self.engine.cooldown_secs(),
            rate: (
                self.sent_at.iter().filter(|at| **at >= cutoff).count(),
                self.config.safety.max_commands_per_minute,
            ),
            cooldown_left: self.cooldown_left(),
        }
    }

    /// A bool parameter's current value, by its contract name. `None` when the
    /// avatar has not reported it yet.
    pub fn param_bool(&self, name: &str) -> Option<bool> {
        self.params
            .iter()
            .find(|param| param.spec.name == name)?
            .value
            .as_ref()?
            .as_bool()
    }
}

/// Age of a parameter change, e.g. `3s`, `2m`.
pub fn ago(at: Option<Instant>) -> String {
    let Some(at) = at else {
        return "-".into();
    };
    let secs = at.elapsed().as_secs();
    if secs < 60 {
        format!("{secs}s")
    } else if secs < 3600 {
        format!("{}m", secs / 60)
    } else {
        format!("{}h", secs / 3600)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn ctrl(character: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(character), KeyModifiers::CONTROL)
    }

    /// Open the inline editor on a bool, flip it, and apply it to the draft.
    fn flip_dry_run(app: &mut App) {
        app.cursor = Field::ALL
            .iter()
            .position(|field| *field == Field::DryRun)
            .unwrap();
        app.on_key(key(KeyCode::Enter));
        app.on_key(key(KeyCode::Right));
        app.on_key(key(KeyCode::Enter));
    }

    fn app() -> App {
        App::new(
            Config::default(),
            PathBuf::from("/tmp/test.toml"),
            true,
            LinkState::Disabled,
            PiShockState::Disabled("test".into()),
        )
    }

    fn temp_config(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|delta| delta.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir().join(format!("shocky-{tag}-{}-{nanos}.toml", std::process::id()))
    }

    fn temp_log_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("shocky-applog-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn tabs_move_between_pages() {
        let mut app = app();
        assert_eq!(app.page, Page::Status);
        app.on_key(key(KeyCode::Tab));
        assert_eq!(app.page, Page::Settings);
        app.on_key(key(KeyCode::Tab));
        assert_eq!(app.page, Page::Tests);
        app.on_key(key(KeyCode::Char('1')));
        assert_eq!(app.page, Page::Status);
    }

    #[test]
    fn value_edit_stages_a_toggle_and_marks_it_dirty() {
        let mut app = app();
        app.page = Page::Settings;
        app.cursor = Field::ALL
            .iter()
            .position(|field| *field == Field::DryRun)
            .unwrap();

        assert!(app.config.safety.dry_run);
        app.on_key(key(KeyCode::Char(' ')));
        assert!(
            app.value_edit.is_some(),
            "space did not open the value editor"
        );
        assert!(
            app.config.safety.dry_run,
            "opening the editor changed the live value"
        );
        app.on_key(key(KeyCode::Right));
        assert!(!app.draft.safety.dry_run);
        assert!(
            app.config.safety.dry_run,
            "the draft leaked into the live config before save"
        );
        assert!(app.is_dirty());
        app.on_key(key(KeyCode::Enter));

        assert!(app.value_edit.is_none());
        assert!(!app.draft.safety.dry_run);
    }

    #[test]
    fn the_power_switch_is_not_a_setting() {
        let mut app = app();
        assert!(!app.armed);
        app.on_key(key(KeyCode::Char('p')));
        assert!(app.armed, "p did not arm the bridge");
        assert!(
            !app.is_dirty(),
            "arming should not count as an unsaved setting"
        );

        let text = app.config.to_toml().unwrap();
        assert!(
            !text.contains("gameon = true"),
            "arming leaked into the saved file: {text}"
        );
        assert!(
            !text.contains("armed"),
            "the switch has no config key: {text}"
        );

        app.on_key(key(KeyCode::Char('p')));
        assert!(!app.armed);
        assert!(matches!(
            app.pishock,
            PiShockState::Standby | PiShockState::Disabled(_)
        ));
    }

    #[test]
    fn value_editor_steps_and_stays_in_range() {
        let mut app = app();
        app.page = Page::Settings;
        app.cursor = Field::ALL
            .iter()
            .position(|f| *f == Field::HardCap)
            .unwrap();

        app.on_key(key(KeyCode::Enter));
        app.on_key(key(KeyCode::Right));
        assert_eq!(app.draft.safety.hard_cap_percent, 21);
        assert_eq!(
            app.config.safety.hard_cap_percent, 20,
            "the live value changed before save"
        );

        for _ in 0..200 {
            app.on_key(key(KeyCode::Left));
        }
        assert_eq!(app.draft.safety.hard_cap_percent, 1);
        app.on_key(key(KeyCode::Right));
        assert_eq!(app.draft.safety.hard_cap_percent, 2);
    }

    #[test]
    fn historical_rows_are_read_only() {
        let mut app = app();
        app.page = Page::Settings;
        let before = app.config.clone();

        for field in [Field::Funtype, Field::MinRoll, Field::LastGambaVal] {
            app.cursor = Field::ALL.iter().position(|f| *f == field).unwrap();
            app.on_key(key(KeyCode::Char(' ')));
            app.on_key(key(KeyCode::Right));
            app.on_key(key(KeyCode::Enter));
        }

        assert_eq!(app.config, before, "a historical value was changed");
        assert!(!app.is_dirty());
        assert!(
            app.log
                .iter()
                .any(|line| line.text().contains("is historical")),
            "no explanation in the log"
        );
    }

    #[test]
    fn sections_run_account_safety_pishock_then_historical() {
        let sections = [
            Section::Account,
            Section::Safety,
            Section::PiShock,
            Section::Historical,
        ];
        assert_eq!(sections.map(Section::icon), ["@", "!", "~", "#"]);
        assert_eq!(
            sections.map(Section::name),
            ["Account", "Safety", "PiShock", "Historical"]
        );

        // Field order follows the sections, and never goes back.
        let mut previous = 0;
        for field in Field::ALL {
            let index = sections
                .iter()
                .position(|section| *section == field.section())
                .unwrap();
            assert!(
                index >= previous,
                "{:?} jumped back to an earlier section",
                field
            );
            previous = index;
        }
        assert!(Field::ALL.last().is_some_and(|field| field.is_historical()));
    }

    #[test]
    fn funtype_drives_the_mode() {
        let mut app = app();
        for (raw, expected) in [(1, "vibrate"), (0, "shock"), (2, "idle")] {
            feed(&mut app, "funtype", Arg::Int(raw));
            assert_eq!(app.mode_name(), expected, "funtype {raw}");
        }
    }

    #[test]
    fn live_radials_replace_the_historical_band() {
        let mut app = app();
        assert_eq!(app.engine.duration(), 4, "history is the fallback");

        feed(&mut app, "duration", Arg::Float(0.9));
        feed(&mut app, "minroll", Arg::Float(0.15));
        feed(&mut app, "maxroll", Arg::Float(0.45));
        feed(&mut app, "cooldownset", Arg::Float(0.03));

        assert_eq!(app.engine.duration(), 9);
        assert_eq!(app.engine.min_roll(), 15);
        assert_eq!(app.engine.max_roll(), 45);
        assert_eq!(app.engine.cooldown_secs(), 3);
    }

    #[test]
    fn j_and_k_browse_the_parameter_table() {
        let mut app = app();
        assert_eq!(app.param_cursor, 0);
        app.on_key(key(KeyCode::Char('j')));
        assert_eq!(app.param_cursor, 1);
        for _ in 0..50 {
            app.on_key(key(KeyCode::Char('j')));
        }
        assert_eq!(app.param_cursor, app.params.len() - 1);
        app.on_key(key(KeyCode::Char('k')));
        assert_eq!(app.param_cursor, app.params.len() - 2);
    }

    #[test]
    fn the_last_three_tests_are_the_only_pishock_ones() {
        assert_eq!(TestAction::ALL.len(), 7);
        for action in &TestAction::ALL[..4] {
            assert_eq!(action.target(), TestTarget::Osc, "{action:?}");
            assert_eq!(action.target().icon(), "⇄");
        }
        for action in &TestAction::ALL[4..] {
            assert_eq!(action.target(), TestTarget::PiShock, "{action:?}");
            assert_eq!(action.target().icon(), "↯");
        }
    }

    #[test]
    fn a_pishock_test_without_arming_only_raises_a_banner() {
        let mut app = app();
        app.page = Page::Tests;
        app.run_test(TestAction::Shock);

        assert!(
            app.banners()
                .iter()
                .any(|banner| banner.text.contains("Armed mode is required")),
            "no armed-mode banner"
        );
        assert!(
            app.log
                .iter()
                .any(|line| line.text().contains("test blocked")),
            "the refusal was not logged"
        );
        assert_eq!(app.config.history.number_of_shocks, 0);
    }

    #[test]
    fn saving_writes_the_file() {
        let path = std::env::temp_dir().join(format!(
            "shocky-bridge-app-test-{}.toml",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);

        let mut app = App::new(
            Config::default(),
            path.clone(),
            true,
            LinkState::Disabled,
            PiShockState::Disabled("test".into()),
        );
        app.page = Page::Settings;
        flip_dry_run(&mut app);
        app.on_key(ctrl('s'));

        assert!(!app.is_dirty());
        assert!(path.exists());
        let loaded = Config::load(&path).unwrap();
        assert!(!loaded.safety.dry_run);
        assert!(!loaded.history.gameon, "arming leaked into the file");

        let _ = std::fs::remove_file(&path);
    }

    fn feed(app: &mut App, name: &str, arg: Arg) {
        let address = params::address(&app.config.osc.prefix, name);
        app.on_osc(&address, vec![arg], Instant::now());
    }

    #[test]
    fn osc_updates_the_parameter_table() {
        let mut app = app();
        feed(&mut app, "onoroff", Arg::Bool(true));

        let view = app
            .params
            .iter()
            .find(|view| view.spec.name == "onoroff")
            .unwrap();
        assert_eq!(view.value, Some(Arg::Bool(true)));
        assert!(view.changed_at.is_some());
    }

    #[test]
    fn int_and_float_parameters_are_coerced_to_their_declared_kind() {
        let mut app = app();
        feed(&mut app, "funtype", Arg::Float(2.0));
        feed(&mut app, "maxroll", Arg::Int(7));

        let funtype = app
            .params
            .iter()
            .find(|view| view.spec.name == "funtype")
            .unwrap();
        assert_eq!(funtype.value, Some(Arg::Int(2)));

        let maxroll = app
            .params
            .iter()
            .find(|view| view.spec.name == "maxroll")
            .unwrap();
        assert_eq!(maxroll.value, Some(Arg::Float(7.0)));
    }

    #[test]
    fn a_touch_rise_counts_and_records_the_pulse_width() {
        let mut app = app();
        app.capture.start();

        let start = Instant::now();
        app.record_touch(true, start);
        app.record_touch(false, start + Duration::from_millis(11));

        assert_eq!(app.pokes, 1);
        assert_eq!(app.capture.rises, 1);
        assert_eq!(app.capture.falls, 1);
        assert_eq!(app.capture.last_width.map(|w| w.as_millis()), Some(11));
    }

    #[test]
    fn our_own_simulated_poke_is_ignored_on_the_way_back() {
        let mut app = app();
        app.armed = true;
        app.engine.set_armed(true);
        app.engine.set_powered(true);
        let now = Instant::now();
        app.echo_guard = Some(now);
        app.record_touch(true, now);

        let actions = app.engine.tick(now + Duration::from_secs(3));
        assert_eq!(app.pokes, 0);
        assert_eq!(app.engine.fires(), 0, "the echo guard did not hold");
        assert!(
            !actions
                .iter()
                .any(|action| matches!(action, crate::engine::EngineAction::Fire(_))),
            "a simulated OSC poke turned into a PiShock command: {actions:?}"
        );
    }

    #[test]
    fn a_rolled_command_respects_the_hard_cap() {
        let mut app = app();
        app.armed = true;
        app.config.safety.dry_run = false;
        app.config.safety.hard_cap_percent = 20;
        app.engine.set_armed(true);
        app.engine.set_powered(true);
        app.engine.set_hard_cap(app.config.safety.hard_cap_percent);
        feed(&mut app, "minroll", Arg::Float(0.95));
        feed(&mut app, "maxroll", Arg::Float(1.0));

        feed(&mut app, "TouchPoint_0", Arg::Bool(true));
        app.tick();

        // The command the engine rolled must carry the clamped intensity.
        let fired = app.log.iter().any(|line| line.text().contains("shock 20%"));
        assert!(
            fired || app.engine.fires() == 0,
            "the roll broke the hard cap"
        );
    }

    #[test]
    fn a_touchpoint_beyond_the_table_is_still_counted() {
        let mut app = app();
        feed(&mut app, "TouchPoint_3", Arg::Bool(true));
        assert_eq!(app.pokes, 1);
    }

    #[test]
    fn foreign_addresses_are_ignored() {
        let mut app = app();
        app.on_osc(
            "/avatar/parameters/VRCEmote",
            vec![Arg::Int(1)],
            Instant::now(),
        );
        assert!(app.params.iter().all(|view| view.value.is_none()));
    }

    #[test]
    fn the_tests_page_cursor_and_value_are_bounded() {
        let mut app = app();
        app.on_key(key(KeyCode::Char('3')));
        for _ in 0..40 {
            app.on_key(key(KeyCode::Char('j')));
        }
        assert_eq!(app.test_cursor, TestAction::ALL.len() - 1);

        app.test_cursor = TestAction::ALL
            .iter()
            .position(|action| *action == TestAction::SendRandomnum)
            .unwrap();
        for _ in 0..40 {
            app.on_key(key(KeyCode::Right));
        }
        assert_eq!(app.test_value, TEST_VALUES.len() - 1);
    }

    #[test]
    fn a_live_beep_reaches_the_broker_and_the_log() {
        use crate::config::Transport;
        use crate::pishock::{Creds, Device, Start};
        use futures_util::{SinkExt, StreamExt};
        use tokio_tungstenite::tungstenite::Message;

        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let listener = runtime
            .block_on(async { tokio::net::TcpListener::bind("127.0.0.1:0").await })
            .unwrap();
        let port = listener.local_addr().unwrap().port();

        let server = runtime.spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut socket = tokio_tungstenite::accept_async(stream).await.unwrap();
            let mut seen = Vec::new();
            while let Some(message) = socket.next().await {
                let Ok(Message::Text(text)) = message else {
                    continue;
                };
                let text = text.to_string();
                let reply = if text.contains("PUBLISH") {
                    r#"{"ErrorCode":null,"IsError":false,"Message":"Publish successful.","OriginalCommand":"PUBLISH"}"#
                } else {
                    r#"{"ErrorCode":null,"IsError":false,"Message":"PONG","OriginalCommand":"PING"}"#
                };
                seen.push(text);
                socket.send(Message::text(reply)).await.unwrap();
            }
            seen
        });

        let start = Start {
            transport: Transport::BrokerV2,
            creds: Creds {
                username: "user".into(),
                apikey: "key".into(),
                name: "VRCOSCSHOCK".into(),
                code: String::new(),
            },
            broker_url: format!("ws://127.0.0.1:{port}/v2"),
            api_auth_url: "http://127.0.0.1:1/auth".into(),
            api_devices_url: "http://127.0.0.1:1/devices".into(),
            api_operate_url: "http://127.0.0.1:1/operate".into(),
            verify_url: "http://127.0.0.1:1/verify".into(),
            device: Some(Device {
                user_id: "123".into(),
                client_id: "6969".into(),
                shocker_id: "321".into(),
                hub: "local".into(),
                shocker: "shocker".into(),
                paused: false,
            }),
        };

        let client = crate::pishock::Client::spawn(start).unwrap();
        let mut app = App::new(
            Config::default(),
            PathBuf::from("/tmp/beep.toml"),
            false,
            LinkState::Disabled,
            PiShockState::Running(client),
        );
        app.armed = true;
        app.engine.set_armed(true);
        app.config.safety.dry_run = false;

        app.run_test(TestAction::Beep);

        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            app.tick();
            let sent = app.log.iter().any(|line| line.text().contains("beep 1%"));
            if sent {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(
            app.log.iter().any(|line| line.text().contains("beep 1%")),
            "no command line reached the app"
        );
        assert!(
            app.log
                .iter()
                .any(|line| line.text().contains("Publish successful")),
            "broker ack did not reach the app"
        );

        drop(app);
        let seen = runtime.block_on(server).unwrap();
        assert!(
            seen.iter()
                .any(|text| text.contains("PUBLISH") && text.contains("\"m\":\"b\"")),
            "publish never reached the broker: {seen:?}"
        );
    }

    #[test]
    fn clicking_the_power_switch_arms_and_disarms() {
        let mut app = app();
        let area = screen();
        let rect = crate::ui::power_switch_rect(area, app.banners().len()).expect("no plate");

        app.on_mouse(
            mouse(
                MouseEventKind::Down(MouseButton::Left),
                rect.x + 1,
                rect.y + 1,
            ),
            area,
        );
        assert!(app.armed, "the switch did not arm");
        assert!(app.log.iter().any(|line| line.text().contains("power on")));

        app.on_mouse(
            mouse(
                MouseEventKind::Down(MouseButton::Left),
                rect.x + 1,
                rect.y + 1,
            ),
            area,
        );
        assert!(!app.armed, "the switch did not disarm");
    }

    #[test]
    fn arming_writes_codeon_and_a_roll_writes_the_display() {
        use crate::osc::{Packet, decode};
        use std::net::UdpSocket;

        let peer = UdpSocket::bind("127.0.0.1:0").unwrap();
        peer.set_read_timeout(Some(Duration::from_millis(50)))
            .unwrap();
        let listen = {
            let probe = UdpSocket::bind("127.0.0.1:0").unwrap();
            probe.local_addr().unwrap()
        };
        let link = Link::spawn(listen, peer.local_addr().unwrap()).unwrap();
        let mut app = App::new(
            Config::default(),
            PathBuf::from("/tmp/feedback.toml"),
            false,
            LinkState::Running(link),
            PiShockState::Disabled("test".into()),
        );

        app.set_armed(true);

        let mut buf = [0u8; 512];
        let mut seen: Vec<(String, Vec<Arg>)> = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline && seen.len() < 8 {
            app.tick();
            if let Ok((len, _)) = peer.recv_from(&mut buf)
                && let Ok(Packet::Message(message)) = decode(&buf[..len])
            {
                seen.push((message.address, message.args));
            }
        }

        let codeon = seen
            .iter()
            .find(|(address, _)| address.ends_with("/codeon"))
            .expect("arming wrote no codeon");
        assert_eq!(codeon.1, vec![Arg::Bool(true)]);
        assert!(
            seen.iter().all(|(_, args)| args.first() != Some(&Arg::Nil)),
            "a nil argument went out: {seen:?}"
        );
        assert!(
            seen.iter()
                .any(|(address, _)| address.ends_with("/funtype")),
            "the state bundle lacked funtype: {seen:?}"
        );

        app.announce_roll(&Command {
            op: Op::Vibrate,
            intensity: 7,
            duration_secs: 2,
        });
        assert_eq!(
            app.last_roll.map(|roll| roll.op),
            Some(Some(Op::Vibrate)),
            "the panel badge would name the wrong operation"
        );

        let mut numbers: Vec<(String, Vec<Arg>)> = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline && numbers.len() < 2 {
            if let Ok((len, _)) = peer.recv_from(&mut buf)
                && let Ok(Packet::Message(message)) = decode(&buf[..len])
            {
                numbers.push((message.address, message.args));
            }
        }

        let randomnum = numbers
            .iter()
            .find(|(address, _)| address.ends_with("/randomnum"))
            .expect("the roll wrote no randomnum");
        let percent = randomnum.1[0].as_f32().expect("randomnum is not a float");
        assert!((percent - 0.07).abs() < 0.001, "randomnum = {percent}");

        let randomint = numbers
            .iter()
            .find(|(address, _)| address.ends_with("/randomint"))
            .expect("the roll wrote no randomint");
        let face = randomint.1[0].as_i32().expect("randomint is not an int");
        assert!((0..=3).contains(&face), "idle face {face}");
        assert_eq!(app.config.history.last_gamba_val, 7);
    }

    #[test]
    fn quitting_disarms_and_releases_the_cooldown_face() {
        use std::net::UdpSocket;

        let peer = UdpSocket::bind("127.0.0.1:0").unwrap();
        let listen = {
            let probe = UdpSocket::bind("127.0.0.1:0").unwrap();
            probe.local_addr().unwrap()
        };
        let link = Link::spawn(listen, peer.local_addr().unwrap()).unwrap();
        let mut app = App::new(
            Config::default(),
            PathBuf::from("/tmp/shutdown.toml"),
            false,
            LinkState::Running(link),
            PiShockState::Disabled("test".into()),
        );
        app.set_armed(true);
        assert!(app.armed);

        app.shutdown();

        assert!(!app.armed, "shutdown left the switch on");
        let cooldown = app
            .params
            .iter()
            .find(|view| view.spec.name == "cooldownbool")
            .and_then(|view| view.value.clone());
        assert_eq!(cooldown, Some(Arg::Bool(false)));
        let codeon = app
            .params
            .iter()
            .find(|view| view.spec.name == "codeon")
            .and_then(|view| view.value.clone());
        assert_eq!(codeon, Some(Arg::Bool(false)), "codeon was left open");
    }

    /// An app with a real loopback OSC link, so tests can read every write.
    fn live_app(tag: &str) -> (App, std::net::UdpSocket) {
        use std::net::UdpSocket;

        let peer = UdpSocket::bind("127.0.0.1:0").unwrap();
        peer.set_read_timeout(Some(Duration::from_millis(50)))
            .unwrap();
        let listen = {
            let probe = UdpSocket::bind("127.0.0.1:0").unwrap();
            probe.local_addr().unwrap()
        };
        let link = Link::spawn(listen, peer.local_addr().unwrap()).unwrap();
        let app = App::new(
            Config::default(),
            PathBuf::from(format!("/tmp/{tag}.toml")),
            false,
            LinkState::Running(link),
            PiShockState::Disabled("test".into()),
        );
        (app, peer)
    }

    fn read_packets(peer: &std::net::UdpSocket, want: usize) -> Vec<(String, Vec<Arg>)> {
        use crate::osc::{Packet, decode};

        let mut seen = Vec::new();
        let mut buf = [0u8; 512];
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline && seen.len() < want {
            if let Ok((len, _)) = peer.recv_from(&mut buf)
                && let Ok(Packet::Message(message)) = decode(&buf[..len])
            {
                seen.push((message.address, message.args));
            }
        }
        seen
    }

    #[test]
    fn a_restarted_disarmed_app_closes_the_avatar_gates() {
        let (mut app, peer) = live_app("startup-gates");
        app.tick();

        let seen = read_packets(&peer, 2);
        assert!(
            seen.iter()
                .any(|(address, args)| address.ends_with("/codeon")
                    && args.first() == Some(&Arg::Bool(false))),
            "startup did not close codeon: {seen:?}"
        );
        assert!(
            seen.iter()
                .any(|(address, args)| address.ends_with("/cooldownbool")
                    && args.first() == Some(&Arg::Bool(false))),
            "startup did not release cooldownbool: {seen:?}"
        );
        assert!(
            seen.iter()
                .all(|(address, _)| !address.ends_with("/randomnum")
                    && !address.ends_with("/randomint")
                    && !address.ends_with("/funtype")),
            "the disarmed gate packet carried display state: {seen:?}"
        );
        assert!(
            app.log
                .iter()
                .any(|line| line.text().contains("gates closed")),
            "closing the gates at startup left no log line"
        );
    }

    #[test]
    fn a_disarmed_poke_releases_the_face_and_never_rolls() {
        let (mut app, peer) = live_app("disarmed-poke");
        feed(&mut app, "TouchPoint_0", Arg::Bool(true));
        app.tick();

        let seen = read_packets(&peer, 3);
        assert!(
            seen.iter()
                .any(|(address, args)| address.ends_with("/cooldownbool")
                    && args.first() == Some(&Arg::Bool(false))),
            "a disarmed poke did not release the face: {seen:?}"
        );
        assert!(
            seen.iter()
                .all(|(address, _)| !address.ends_with("/randomnum")
                    && !address.ends_with("/randomint")),
            "a disarmed poke wrote display state: {seen:?}"
        );
        assert_eq!(app.engine.fires(), 0, "a disarmed poke rolled a command");
        assert!(
            app.log.iter().any(|line| line.text().contains("not armed")),
            "the ignored poke left no log line"
        );
    }

    #[test]
    fn the_disarmed_gate_is_held_every_ten_seconds() {
        let (mut app, peer) = live_app("gate-beat");
        app.tick();
        let first = read_packets(&peer, 2);
        assert!(first.len() >= 2, "the start-up gate never went out");

        // Pretend the last write was more than a beat ago.
        app.gate_closed_at = Some(Instant::now() - STATE_PUSH - Duration::from_secs(1));
        app.tick();
        let second = read_packets(&peer, 2);
        assert!(
            second
                .iter()
                .any(|(address, args)| address.ends_with("/codeon")
                    && args.first() == Some(&Arg::Bool(false))),
            "the gate was not re-sent after the beat: {second:?}"
        );
    }

    #[test]
    fn disarming_releases_a_cooldown_left_open() {
        let (mut app, _peer) = live_app("disarm-release");
        app.set_armed(true);
        app.set_armed(false);

        let cooldown = app
            .params
            .iter()
            .find(|view| view.spec.name == "cooldownbool")
            .and_then(|view| view.value.clone());
        assert_eq!(
            cooldown,
            Some(Arg::Bool(false)),
            "disarming left the cooldown face latched"
        );
    }

    #[test]
    fn an_idle_poke_releases_the_cooldown_face() {
        let (mut app, peer) = live_app("idle-release");
        app.armed = true;
        app.engine.set_armed(true);
        app.engine.set_powered(true);
        app.engine.set_mode(Mode::Idle);

        feed(&mut app, "TouchPoint_0", Arg::Bool(true));
        app.tick();

        let seen = read_packets(&peer, 1);
        assert!(
            seen.iter()
                .any(|(address, args)| address.ends_with("/cooldownbool")
                    && args.first() == Some(&Arg::Bool(false))),
            "an idle poke left the face latched: {seen:?}"
        );
        assert_eq!(app.engine.fires(), 0, "idle sent a command");
    }

    fn mouse(kind: MouseEventKind, column: u16, row: u16) -> MouseEvent {
        MouseEvent {
            kind,
            column,
            row,
            modifiers: KeyModifiers::NONE,
        }
    }

    fn screen() -> ratatui::layout::Rect {
        ratatui::layout::Rect::new(0, 0, 120, 45)
    }

    /// Body and footer as the app lays them out, banners included.
    fn bands(app: &App) -> (ratatui::layout::Rect, ratatui::layout::Rect) {
        let (_, _, body, footer) = crate::ui::frame_regions(screen(), app.banners().len());
        (body, footer)
    }

    #[test]
    fn clicking_a_tab_switches_pages() {
        let mut app = app();
        let area = screen();
        let (_, footer) = bands(&app);
        let (_, rect) = crate::ui::tab_rects(footer)
            .into_iter()
            .find(|(page, _)| *page == Page::Tests)
            .expect("no tests tab");

        app.on_mouse(
            mouse(MouseEventKind::Down(MouseButton::Left), rect.x + 1, rect.y),
            area,
        );
        assert_eq!(app.page, Page::Tests);
    }

    #[test]
    fn clicking_a_setting_selects_it_then_acts() {
        let mut app = app();
        app.page = Page::Settings;
        let area = screen();
        let (body_area, _) = bands(&app);
        let (table, _) = crate::ui::settings_regions(body_area);
        let body = crate::ui::table_body(table);
        let dry_run = Field::ALL
            .iter()
            .position(|field| *field == Field::DryRun)
            .unwrap() as u16;

        app.on_mouse(
            mouse(
                MouseEventKind::Down(MouseButton::Left),
                body.x + 2,
                body.y + dry_run,
            ),
            area,
        );
        assert_eq!(app.cursor, dry_run as usize);
        assert!(app.config.safety.dry_run, "one click should only select");

        app.on_mouse(
            mouse(
                MouseEventKind::Down(MouseButton::Left),
                body.x + 2,
                body.y + dry_run,
            ),
            area,
        );
        assert!(
            app.value_edit.is_some(),
            "the second click should open the value editor"
        );
        assert!(
            app.config.safety.dry_run,
            "opening the editor must not change the live value"
        );
    }

    #[test]
    fn the_wheel_scrolls_the_log_when_over_it() {
        let mut app = app();
        for index in 0..40 {
            app.log.push(Level::Warn, format!("line {index}"));
        }
        let area = screen();
        let (body_area, _) = bands(&app);
        let (_, _, log) = crate::ui::status_regions(body_area, false);

        app.on_mouse(mouse(MouseEventKind::ScrollUp, log.x + 2, log.y + 1), area);
        assert!(app.log.scroll() > 0, "wheel did not scroll the log");

        app.on_mouse(
            mouse(MouseEventKind::ScrollDown, log.x + 2, log.y + 1),
            area,
        );
        assert_eq!(
            app.log.scroll(),
            0,
            "scrolling back did not return to the tail"
        );
    }

    #[test]
    fn the_wheel_over_the_parameter_table_moves_the_selection() {
        let mut app = app();
        // The table only exists in debug live: v, or a non-verbose log.
        app.log.set_verbose(false);
        let area = screen();
        let (body_area, _) = bands(&app);
        let (_, params, _) = crate::ui::status_regions(body_area, true);
        let body = crate::ui::table_body(params);

        app.on_mouse(mouse(MouseEventKind::ScrollDown, body.x + 1, body.y), area);
        assert_eq!(app.param_cursor, 1);
    }

    #[test]
    fn clicking_a_test_row_twice_runs_it() {
        let mut app = app();
        app.page = Page::Tests;
        let area = screen();
        let (body_area, _) = bands(&app);
        let (table, _) = crate::ui::tests_regions(body_area);
        let body = crate::ui::table_body(table);
        let row = TestAction::ALL
            .iter()
            .position(|action| *action == TestAction::SimulatePoke)
            .unwrap() as u16;

        app.on_mouse(
            mouse(
                MouseEventKind::Down(MouseButton::Left),
                body.x + 2,
                body.y + row,
            ),
            area,
        );
        assert_eq!(app.test_cursor, row as usize);
        assert!(
            !app.log
                .iter()
                .any(|line| line.text().contains("OSC is disabled")),
            "one click should not run the action"
        );

        app.on_mouse(
            mouse(
                MouseEventKind::Down(MouseButton::Left),
                body.x + 2,
                body.y + row,
            ),
            area,
        );
        assert!(
            app.log
                .iter()
                .any(|line| line.text().contains("OSC is disabled")),
            "the second click should run it"
        );
    }

    #[test]
    fn standby_blocks_commands_until_armed() {
        let mut app = app();
        app.config.safety.dry_run = false;
        app.run_test(TestAction::Beep);
        assert!(
            app.log.iter().any(|line| line.text().contains("not armed")),
            "command was not blocked while disarmed"
        );
    }

    #[test]
    fn arming_without_credentials_explains_itself() {
        let path = std::env::temp_dir().join(format!("shocky-arm-{}.toml", std::process::id()));
        let mut app = App::new(
            Config::default(),
            path,
            true,
            LinkState::Disabled,
            PiShockState::Standby,
        );
        assert!(matches!(app.pishock, PiShockState::Standby));

        app.set_armed(true);

        assert!(app.armed);
        assert!(matches!(app.pishock, PiShockState::Disabled(_)));
        assert!(
            app.banners()
                .iter()
                .any(|banner| banner.text.contains("PiShock is off")),
            "no banner after arming without credentials"
        );
    }

    #[test]
    fn a_command_is_reported_on_one_line() {
        let mut app = app();
        app.log_command(
            &Command {
                op: Op::Vibrate,
                intensity: 7,
                duration_secs: 3,
            },
            "Publish successful.",
            true,
        );

        let line = app.log.iter().last().unwrap();
        let text = line.text();
        assert!(text.contains("vibrate 7%"), "{text}");
        assert!(text.contains("3s"), "{text}");
        assert!(text.contains('✓'), "{text}");
        assert!(text.contains("Publish successful."), "{text}");
        assert_eq!(line.level, Level::Info);
        assert!(
            line.spans
                .iter()
                .any(|span| span.colour == Some(Color::LightCyan)),
            "the mode was not coloured"
        );
    }

    #[test]
    fn the_stored_log_keeps_info_lines_the_display_filters_out() {
        let dir = temp_log_dir("filtered");
        let file = LogFile::open(&dir).expect("could not open the log file");
        let path = file.path().to_owned();

        let mut app = app();
        app.log.attach_file(file);
        app.log.set_verbose(false);
        app.log.push(Level::Info, "hidden on screen");
        app.log.push(Level::Warn, "visible everywhere");

        let text = std::fs::read_to_string(&path).expect("could not read the log file");
        assert!(text.contains("hidden on screen"), "{text}");
        assert!(text.contains("visible everywhere"), "{text}");
        assert!(
            app.log
                .view(10)
                .iter()
                .all(|line| line.level != Level::Info),
            "the display filter stopped working"
        );

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_command_line_reaches_the_stored_log_verbatim() {
        let dir = temp_log_dir("command");
        let file = LogFile::open(&dir).expect("could not open the log file");
        let path = file.path().to_owned();

        let mut app = app();
        app.log.attach_file(file);
        app.log_command(
            &Command {
                op: Op::Vibrate,
                intensity: 3,
                duration_secs: 1,
            },
            "Publish successful.",
            true,
        );

        // If the screen ever disagrees with the wire again, this line is the
        // evidence of what the app actually logged.
        let text = std::fs::read_to_string(&path).expect("could not read the log file");
        assert!(text.contains(" info  * vibrate 3%"), "{text}");
        assert!(text.contains("Publish successful."), "{text}");

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_stored_log_captures_the_startup_lines() {
        let dir = temp_log_dir("startup");
        let file = LogFile::open(&dir).expect("could not open the log file");
        let path = file.path().to_owned();

        let _app = App::with_log_file(
            Config::default(),
            PathBuf::from("/tmp/start.toml"),
            false,
            LinkState::Disabled,
            PiShockState::Disabled("test".into()),
            Some(file),
        );

        let text = std::fs::read_to_string(&path).expect("could not read the log file");
        assert!(
            text.contains(&format!("log file: {}", path.display())),
            "{text}"
        );
        assert!(text.contains("config: /tmp/start.toml"), "{text}");
        assert!(text.contains("OSC disabled"), "{text}");

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn no_log_or_settings_text_is_wider_than_one_cell() {
        use unicode_width::UnicodeWidthChar;

        // A two-cell glyph is what let the renderer tear a row: the backend
        // prints consecutive cells without moving the cursor, so anything
        // wider than one column shifts the rest of the line. Keep every cell
        // of the log line and of the settings table to a single column.
        let mut app = app();
        app.log_command(
            &Command {
                op: Op::Vibrate,
                intensity: 7,
                duration_secs: 3,
            },
            "Publish successful.",
            true,
        );

        let cells = app
            .log
            .iter()
            .flat_map(|line| line.spans.iter())
            .map(|span| span.text.clone())
            .chain(Field::ALL.into_iter().flat_map(|field| {
                let (visible, original) = field.display_label();
                [
                    field.section().icon().to_owned(),
                    field.section().name().to_owned(),
                    visible,
                    original.to_owned(),
                    field.value(&app.config),
                ]
            }))
            .chain(TestAction::ALL.into_iter().flat_map(|action| {
                [
                    action.target().icon().to_owned(),
                    action.label().to_owned(),
                    action.note().to_owned(),
                ]
            }));

        for text in cells {
            for ch in text.chars() {
                assert!(
                    ch.width().unwrap_or(0) <= 1,
                    "{ch:?} in {text:?} is wider than one cell"
                );
            }
        }
    }

    #[test]
    fn the_cooldown_blocks_a_second_command() {
        let mut app = app();
        app.armed = true;
        app.config.safety.dry_run = false;

        app.on_shock_event(ShockEvent::Sent {
            op: Op::Beep,
            intensity: 1,
            duration_secs: 1,
        });
        assert!(app.cooldown_left().is_some());

        app.run_test(TestAction::Vibrate);
        assert!(
            app.log
                .iter()
                .any(|line| line.text().contains("cooling down")),
            "the cooldown did not block the second command"
        );
    }

    #[test]
    fn quiet_mode_hides_info_lines() {
        let mut app = app();
        app.log.push(Level::Info, "hidden info");
        app.log.push(Level::Warn, "shown warn");
        app.log.set_verbose(false);

        let texts: Vec<String> = app
            .log
            .view(50)
            .into_iter()
            .map(|line| line.text())
            .collect();
        assert!(texts.iter().any(|text| text == "shown warn"));
        assert!(!texts.iter().any(|text| text == "hidden info"));
    }

    #[test]
    fn scrolled_log_stays_put_when_new_lines_arrive() {
        let mut app = app();
        for index in 0..20 {
            app.log.push(Level::Warn, format!("line {index}"));
        }
        app.log.scroll_by(5);

        let before: Vec<String> = app
            .log
            .view(5)
            .into_iter()
            .map(|line| line.text())
            .collect();
        app.log.push(Level::Warn, "newcomer");
        let after: Vec<String> = app
            .log
            .view(5)
            .into_iter()
            .map(|line| line.text())
            .collect();

        assert_eq!(before, after, "backreading was interrupted by a new line");
        assert!(!after.iter().any(|text| text == "newcomer"));
    }

    #[test]
    fn end_returns_the_log_to_the_tail() {
        let mut app = app();
        for index in 0..20 {
            app.log.push(Level::Warn, format!("line {index}"));
        }
        app.log.scroll_by(8);
        assert!(app.log.scroll() > 0);
        app.on_key(key(KeyCode::End));
        assert_eq!(app.log.scroll(), 0);
    }

    #[test]
    fn unavailable_stops_the_worker_and_raises_a_retry_banner() {
        let mut app = app();
        app.on_shock_event(ShockEvent::Unavailable {
            reason: "auth returned 404".into(),
        });

        assert!(matches!(app.pishock, PiShockState::Failed(_)));
        let banner = app
            .banners()
            .into_iter()
            .find(|banner| banner.tone == BannerTone::Warn)
            .expect("no retry banner");
        assert!(banner.text.contains("404"), "{}", banner.text);
        assert!(banner.text.contains('R'), "{}", banner.text);
    }

    #[test]
    fn overriding_the_name_raises_a_banner_that_can_be_acknowledged() {
        let mut app = app();
        app.config.account.name = "CUSTOM".into();

        let banner = app
            .banners()
            .into_iter()
            .find(|banner| banner.text.contains("name is"))
            .expect("no name banner");
        assert!(banner.text.contains("CUSTOM"), "{}", banner.text);
        assert_eq!(banner.tone, BannerTone::Info);

        app.config.safety.warn_name_override = false;
        assert!(
            !app.banners()
                .iter()
                .any(|banner| banner.text.contains("name is"))
        );
    }

    #[test]
    fn ctrl_c_also_asks_before_closing() {
        let mut app = app();
        app.on_key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL));
        assert!(!app.quit, "ctrl-c closed without confirming");
        assert!(app.quit_prompt.is_some());

        app.on_key(key(KeyCode::Enter));
        assert!(app.quit);
    }

    #[test]
    fn ctrl_c_goes_through_the_quit_guard() {
        let mut app = app();
        app.page = Page::Settings;
        flip_dry_run(&mut app);

        app.on_key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL));
        assert!(!app.quit, "ctrl-c skipped the unsaved-changes prompt");
        assert!(app.quit_prompt.is_some());
    }

    #[test]
    fn credentials_can_be_edited_from_the_settings_page() {
        let mut app = app();
        app.page = Page::Settings;
        app.cursor = Field::ALL
            .iter()
            .position(|field| *field == Field::Apikey)
            .unwrap();

        app.on_key(key(KeyCode::Enter));
        assert!(app.editing.is_some(), "enter did not start an edit");
        for character in "abc-123".chars() {
            app.on_key(key(KeyCode::Char(character)));
        }
        app.on_key(key(KeyCode::Backspace));
        app.on_key(key(KeyCode::Enter));

        assert!(app.editing.is_none());
        assert_eq!(app.draft.account.apikey, "abc-12");
        assert_eq!(app.config.account.apikey, "", "the live key changed early");
        assert!(app.is_dirty());
    }

    #[test]
    fn editing_a_credential_can_be_cancelled() {
        let mut app = app();
        app.page = Page::Settings;
        app.cursor = Field::ALL
            .iter()
            .position(|field| *field == Field::ShareCode)
            .unwrap();

        app.on_key(key(KeyCode::Enter));
        for character in "nope".chars() {
            app.on_key(key(KeyCode::Char(character)));
        }
        app.on_key(key(KeyCode::Esc));

        assert!(app.editing.is_none());
        assert_eq!(app.config.account.code, "");
        assert_eq!(app.draft.account.code, "");
        assert!(!app.is_dirty());
    }

    #[test]
    fn secrets_are_masked_in_the_settings_list() {
        let mut app = app();
        app.config.account.apikey = "5c678926-d19e-4f86".into();
        let field = Field::Apikey;
        assert_eq!(field.value(&app.config), "…4f86");
        assert_eq!(field.raw(&app.config), "5c678926-d19e-4f86");
    }

    #[test]
    fn a_clean_quit_still_asks() {
        let mut app = app();
        app.on_key(key(KeyCode::Char('q')));
        assert!(!app.quit, "closed without confirming");
        assert!(
            app.quit_prompt
                .as_ref()
                .is_some_and(|changed| changed.is_empty()),
            "no confirmation prompt"
        );

        // A second q, or Enter, confirms a clean close.
        app.on_key(key(KeyCode::Char('q')));
        assert!(app.quit);
    }

    #[test]
    fn a_clean_prompt_can_be_dismissed() {
        let mut app = app();
        app.on_key(key(KeyCode::Char('q')));
        app.on_key(key(KeyCode::Esc));
        assert!(!app.quit);
        assert!(app.quit_prompt.is_none());
    }

    #[test]
    fn q_cancels_a_dirty_prompt_instead_of_closing() {
        let mut app = app();
        app.page = Page::Settings;
        flip_dry_run(&mut app);

        app.on_key(key(KeyCode::Char('q')));
        assert!(!app.quit);
        assert!(app.quit_prompt.is_some());

        app.on_key(key(KeyCode::Char('q')));
        assert!(!app.quit, "q closed the app with unsaved changes");
        assert!(app.quit_prompt.is_none());
    }

    #[test]
    fn a_dirty_quit_is_blocked_and_lists_the_change() {
        let mut app = app();
        app.page = Page::Settings;
        flip_dry_run(&mut app);
        assert!(app.is_dirty());

        app.on_key(key(KeyCode::Char('q')));
        assert!(!app.quit, "closed with unsaved changes");
        let prompt = app.quit_prompt.clone().expect("no prompt");
        assert!(
            prompt.iter().any(|line| line.contains("dry_run")),
            "{prompt:?}"
        );

        app.on_key(key(KeyCode::Esc));
        assert!(!app.quit);
        assert!(app.quit_prompt.is_none());
    }

    #[test]
    fn discarding_from_the_prompt_quits_without_saving() {
        let mut app = app();
        app.page = Page::Settings;
        flip_dry_run(&mut app);
        app.on_key(key(KeyCode::Char('q')));
        app.on_key(key(KeyCode::Char('d')));
        assert!(app.quit);
        assert!(app.is_dirty());
    }

    #[test]
    fn saving_from_the_prompt_writes_then_quits() {
        let path = std::env::temp_dir().join(format!("shocky-quit-{}.toml", std::process::id()));
        let _ = std::fs::remove_file(&path);

        let mut app = App::new(
            Config::default(),
            path.clone(),
            true,
            LinkState::Disabled,
            PiShockState::Disabled("test".into()),
        );
        app.page = Page::Settings;
        flip_dry_run(&mut app);
        app.on_key(key(KeyCode::Char('q')));
        app.on_key(ctrl('s'));

        assert!(app.quit);
        assert!(!app.is_dirty());
        assert_eq!(
            Config::load(&path).unwrap().safety.dry_run,
            !Config::default().safety.dry_run
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn dry_run_blocks_manual_commands() {
        let mut app = app();
        app.armed = true;
        assert!(app.config.safety.dry_run);
        app.run_test(TestAction::Beep);
        assert!(
            app.log.iter().any(|line| line.text().contains("dry run")),
            "no dry-run warning"
        );
    }

    #[test]
    fn a_live_shock_goes_straight_through_the_safety_chain() {
        let mut app = app();
        app.armed = true;
        app.config.safety.dry_run = false;

        app.run_test(TestAction::Shock);
        assert!(
            !app.log
                .iter()
                .any(|line| line.text().contains("shock is locked")),
            "no session unlock should be involved any more"
        );
        assert!(
            app.log
                .iter()
                .any(|line| line.text().contains("PiShock disabled")),
            "the command reached the send path; only the offline client stopped it"
        );
    }

    #[test]
    fn capture_can_be_started_and_stopped() {
        use std::net::UdpSocket;

        let peer = UdpSocket::bind("127.0.0.1:0").unwrap();
        let listen = {
            let probe = UdpSocket::bind("127.0.0.1:0").unwrap();
            probe.local_addr().unwrap()
        };
        let link = Link::spawn(listen, peer.local_addr().unwrap()).unwrap();
        let mut app = App::new(
            Config::default(),
            PathBuf::from("/tmp/capture.toml"),
            false,
            LinkState::Running(link),
            PiShockState::Disabled("test".into()),
        );
        app.link_status.last_rx = Some(Instant::now());
        app.run_test(TestAction::Capture);
        assert!(app.capture.active, "a live link should start capture");
        app.run_test(TestAction::Capture);
        assert!(!app.capture.active);
    }

    #[test]
    fn every_pulse_on_the_wire_is_counted() {
        use crate::osc::{Packet, encode};
        use std::net::UdpSocket;

        let peer = UdpSocket::bind("127.0.0.1:0").unwrap();
        let listen = {
            let probe = UdpSocket::bind("127.0.0.1:0").unwrap();
            probe.local_addr().unwrap()
        };
        let link = Link::spawn(listen, peer.local_addr().unwrap()).unwrap();
        let mut app = App::new(
            Config::default(),
            PathBuf::from("/tmp/pulses.toml"),
            false,
            LinkState::Running(link),
            PiShockState::Disabled("test".into()),
        );
        app.link_status.last_rx = Some(Instant::now());
        app.run_test(TestAction::Capture);

        let address = params::address(&app.config.osc.prefix, "TouchPoint_0");
        for _ in 0..3 {
            for pressed in [true, false] {
                let bytes = encode(&Packet::message(address.clone(), vec![Arg::Bool(pressed)]));
                peer.send_to(&bytes, listen).unwrap();
            }
        }

        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            app.tick();
            if app.capture.rises == 3 && app.capture.falls == 3 {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }

        assert_eq!(app.capture.rises, 3, "rising edges lost");
        assert_eq!(app.capture.falls, 3, "falling edges lost");
        assert_eq!(app.pokes, 3);
    }

    #[test]
    fn a_full_osc_round_trip_through_the_socket() {
        use crate::osc::{Packet, decode, encode};
        use std::net::UdpSocket;

        // The "VRChat" peer: receives what we write, sends what we should read.
        let peer = UdpSocket::bind("127.0.0.1:0").unwrap();
        peer.set_read_timeout(Some(Duration::from_millis(50)))
            .unwrap();
        let peer_addr = peer.local_addr().unwrap();

        let listen = {
            let probe = UdpSocket::bind("127.0.0.1:0").unwrap();
            probe.local_addr().unwrap()
        };

        let link = Link::spawn(listen, peer_addr).unwrap();
        let mut app = App::new(
            Config::default(),
            PathBuf::from("/tmp/round-trip.toml"),
            false,
            LinkState::Running(link),
            PiShockState::Disabled("test".into()),
        );

        let address = params::address(&app.config.osc.prefix, "onoroff");
        let bytes = encode(&Packet::message(address, vec![Arg::Bool(true)]));
        peer.send_to(&bytes, listen).unwrap();

        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            app.tick();
            let seen = app
                .params
                .iter()
                .any(|view| view.spec.name == "onoroff" && view.value == Some(Arg::Bool(true)));
            if seen {
                break;
            }
            assert!(Instant::now() < deadline, "no inbound parameter");
            std::thread::sleep(Duration::from_millis(10));
        }

        // Now write a simulated poke and watch both edges leave the socket.
        // The disarmed gate heartbeat may share the wire, so keep only the
        // TouchPoint packets.
        app.run_test(TestAction::SimulatePoke);

        let mut written = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut buf = [0u8; 256];
        while Instant::now() < deadline && written.len() < 2 {
            app.tick();
            match peer.recv_from(&mut buf) {
                Ok((len, _)) => {
                    if let Ok(Packet::Message(message)) = decode(&buf[..len])
                        && message.address.ends_with("/TouchPoint_0")
                    {
                        written.push((message.address, message.args));
                    }
                }
                Err(_) => std::thread::sleep(Duration::from_millis(10)),
            }
        }

        assert_eq!(written.len(), 2, "expected press and release: {written:?}");
        assert!(written[0].0.ends_with("/TouchPoint_0"));
        assert_eq!(written[0].1, vec![Arg::Bool(true)]);
        assert_eq!(written[1].1, vec![Arg::Bool(false)]);
    }

    #[test]
    fn notices_are_deduplicated_and_expire() {
        let mut app = app();
        app.notice("hello", BannerTone::Info);
        app.notice("hello", BannerTone::Warn);

        assert_eq!(app.notices.len(), 1, "the same notice stacked twice");
        assert_eq!(app.notices[0].tone, BannerTone::Warn);
        assert!(app.banners().iter().any(|banner| banner.text == "hello"));

        app.notices[0].expires = Instant::now() - Duration::from_secs(1);
        assert!(
            !app.banners().iter().any(|banner| banner.text == "hello"),
            "an expired notice was still drawn"
        );
    }

    #[test]
    fn unsaved_settings_banner_only_appears_on_the_settings_page() {
        let mut app = app();
        app.page = Page::Settings;
        app.draft.safety.dry_run = !app.draft.safety.dry_run;

        assert!(
            app.banners()
                .iter()
                .any(|banner| banner.text.contains("unsaved settings")),
            "no unsaved banner on Settings"
        );

        app.page = Page::Status;
        assert!(
            !app.banners()
                .iter()
                .any(|banner| banner.text.contains("unsaved settings")),
            "the unsaved banner leaked onto another page"
        );
    }

    #[test]
    fn saving_applies_the_draft_and_keeps_the_power_switch_alone() {
        let path = temp_config("apply");
        let _ = std::fs::remove_file(&path);

        let mut app = App::new(
            Config::default(),
            path.clone(),
            false,
            LinkState::Disabled,
            PiShockState::Standby,
        );
        app.armed = true;
        app.page = Page::Settings;
        app.draft.safety.hard_cap_percent = 55;
        app.save();

        assert_eq!(app.config.safety.hard_cap_percent, 55);
        assert!(app.armed, "saving changed the armed state");
        assert!(!app.is_dirty());
        assert_eq!(Config::load(&path).unwrap().safety.hard_cap_percent, 55);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn leaving_dirty_settings_asks_before_switching_pages() {
        let path = temp_config("leave");
        let _ = std::fs::remove_file(&path);

        let mut app = App::new(
            Config::default(),
            path.clone(),
            false,
            LinkState::Disabled,
            PiShockState::Standby,
        );
        app.page = Page::Settings;
        flip_dry_run(&mut app);

        app.on_key(key(KeyCode::Tab));
        assert_eq!(app.page, Page::Settings, "the page changed without asking");
        assert_eq!(app.leave_prompt, Some(Page::Tests));

        app.on_key(key(KeyCode::Esc));
        assert!(app.leave_prompt.is_none());
        assert_eq!(app.page, Page::Settings);

        app.on_key(key(KeyCode::Tab));
        app.on_key(ctrl('s'));
        assert_eq!(app.page, Page::Tests);
        assert!(!app.is_dirty());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn plain_s_no_longer_saves_and_ctrl_s_does() {
        let path = temp_config("ctrls");
        let _ = std::fs::remove_file(&path);

        let mut app = App::new(
            Config::default(),
            path.clone(),
            false,
            LinkState::Disabled,
            PiShockState::Standby,
        );
        app.page = Page::Settings;
        flip_dry_run(&mut app);

        app.on_key(key(KeyCode::Char('s')));
        assert!(app.is_dirty(), "plain s saved the draft");
        assert!(!path.exists(), "plain s wrote the file");

        app.on_key(ctrl('s'));
        assert!(!app.is_dirty());
        assert!(path.exists());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn an_unchanged_saved_secret_is_never_overwritten() {
        let key_value = "5c678926-d19e-4f86".to_owned();
        let mut app = app();
        app.config.account.apikey = key_value.clone();
        app.draft.account.apikey = key_value.clone();
        app.saved.account.apikey = key_value.clone();
        app.page = Page::Settings;
        app.cursor = Field::ALL
            .iter()
            .position(|field| *field == Field::Apikey)
            .unwrap();

        app.on_key(key(KeyCode::Enter));
        assert!(app.editing.is_some());
        assert!(!app.editing.as_ref().unwrap().replacement);
        app.on_key(key(KeyCode::Enter));

        assert_eq!(app.draft.account.apikey, key_value);
        assert!(!app.is_dirty());

        // A real replacement is visible while typing and only moves into the
        // draft on commit.
        app.on_key(key(KeyCode::Enter));
        for character in "new-key".chars() {
            app.on_key(key(KeyCode::Char(character)));
        }
        assert!(app.editing.as_ref().unwrap().replacement);
        assert_eq!(app.editing.as_ref().unwrap().buffer, "new-key");
        app.on_key(key(KeyCode::Enter));
        assert_eq!(app.draft.account.apikey, "new-key");
        assert_eq!(app.config.account.apikey, key_value);
    }

    #[test]
    fn osc_tests_refuse_a_link_that_cannot_carry_them() {
        let mut app = app();
        app.run_test(TestAction::SimulatePoke);
        assert!(
            app.banners()
                .iter()
                .any(|banner| banner.text.contains("OSC is disabled")),
            "no disabled-link banner"
        );

        let peer = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let listen = {
            let probe = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
            probe.local_addr().unwrap()
        };
        app.link = LinkState::Running(Link::spawn(listen, peer.local_addr().unwrap()).unwrap());
        app.run_test(TestAction::Capture);
        assert!(
            app.banners()
                .iter()
                .any(|banner| banner.text.contains("OSC is not live")),
            "capture started without a live link"
        );
        assert!(!app.capture.active);
    }

    #[test]
    fn saving_require_power_applies_to_the_engine() {
        let path = temp_config("require-power");
        let _ = std::fs::remove_file(&path);

        let mut app = App::new(
            Config::default(),
            path.clone(),
            false,
            LinkState::Disabled,
            PiShockState::Standby,
        );
        app.armed = true;
        app.engine.set_armed(true);
        app.engine.set_powered(false);

        let now = Instant::now();
        app.record_touch(true, now);
        let actions = app.engine.tick(now + Duration::from_secs(3));
        assert!(
            !actions
                .iter()
                .any(|action| matches!(action, crate::engine::EngineAction::Fire(_))),
            "the default require_power should block a sleeping collar"
        );

        app.draft.safety.require_power = false;
        app.save();
        app.engine.set_powered(false);

        let later = Instant::now();
        app.record_touch(true, later);
        let actions = app.engine.tick(later + Duration::from_secs(3));
        assert!(
            actions
                .iter()
                .any(|action| matches!(action, crate::engine::EngineAction::Fire(_))),
            "the saved require_power = off did not reach the engine: {actions:?}"
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn saving_writes_the_live_history_not_a_stale_draft() {
        let path = temp_config("history");
        let _ = std::fs::remove_file(&path);

        let mut app = App::new(
            Config::default(),
            path.clone(),
            false,
            LinkState::Disabled,
            PiShockState::Standby,
        );
        app.draft.history.last_gamba_val = 1;
        app.config.history.last_gamba_val = 9;
        app.save();

        assert_eq!(Config::load(&path).unwrap().history.last_gamba_val, 9);
        let _ = std::fs::remove_file(&path);
    }

    fn fire_roll(app: &mut App, intensity: u8, duration_secs: u8) {
        app.apply(EngineAction::Fire(Command {
            op: Op::Shock,
            intensity,
            duration_secs,
        }));
    }

    fn log_text(app: &App) -> String {
        app.log
            .iter()
            .map(|line| line.text().to_string())
            .collect::<Vec<_>>()
            .join(" | ")
    }

    fn note_count(app: &App, needle: &str) -> usize {
        app.log
            .iter()
            .filter(|line| line.text().contains(needle))
            .count()
    }

    #[test]
    fn the_push_writes_the_effective_band_and_duration() {
        let (mut app, peer) = live_app("push-band");
        app.config.safety.hard_cap_percent = 20;
        app.engine.set_hard_cap(20);
        app.config.safety.max_duration_secs = 3;
        app.engine.set_max_duration(3);

        feed(&mut app, "minroll", Arg::Float(0.10));
        feed(&mut app, "maxroll", Arg::Float(0.25));
        feed(&mut app, "duration", Arg::Float(0.9));

        app.set_armed(true);
        let seen = read_packets(&peer, 8);

        let value = |name: &str| {
            seen.iter()
                .rev()
                .find(|(address, _)| address.ends_with(name))
                .and_then(|(_, args)| args.first().and_then(Arg::as_f32))
                .unwrap_or_else(|| panic!("no {name} in {seen:?}"))
        };
        assert!((value("/minroll") - 0.10).abs() < 0.001, "minroll");
        assert!(
            (value("/maxroll") - 0.20).abs() < 0.001,
            "the avatar was told 25 % while the bridge rolls 20 %"
        );
        assert!(
            (value("/duration") - 0.3).abs() < 0.001,
            "the duration cap was not pushed"
        );
    }

    #[test]
    fn a_clipped_band_is_reported_once_per_change() {
        let mut app = app();
        app.engine.set_hard_cap(20);
        feed(&mut app, "maxroll", Arg::Float(0.25));
        feed(&mut app, "minroll", Arg::Float(0.10));

        assert_eq!(note_count(&app, "→ 10–20 %"), 1, "{}", log_text(&app));
        app.report_limits();
        app.report_limits();
        assert_eq!(
            note_count(&app, "→ 10–20 %"),
            1,
            "the ten-second push repeated the note"
        );

        // Widening the avatar's ceiling past the cap keeps the same band, so
        // there is nothing new to say.
        feed(&mut app, "maxroll", Arg::Float(0.30));
        assert_eq!(note_count(&app, "→ 10–20 %"), 1);
    }

    #[test]
    fn an_inverted_band_is_reported_and_repaired() {
        let mut app = app();
        app.engine.set_hard_cap(100);
        feed(&mut app, "minroll", Arg::Float(0.50));
        feed(&mut app, "maxroll", Arg::Float(0.30));

        assert!(
            app.log.iter().any(|line| line
                .text()
                .contains("band conflict: minroll 50 > maxroll 30")),
            "{}",
            log_text(&app)
        );
        let band = app.engine.effective_band();
        assert_eq!((band.lo, band.hi), (1, 30));
    }

    #[test]
    fn a_dry_run_roll_still_updates_the_display() {
        let (mut app, peer) = live_app("dry-announce");
        app.config.safety.dry_run = true;
        app.set_armed(true);
        let _ = read_packets(&peer, 8);

        fire_roll(&mut app, 7, 2);
        let seen = read_packets(&peer, 2);

        let randomnum = seen
            .iter()
            .find(|(address, _)| address.ends_with("/randomnum"))
            .expect("a dry-run roll wrote no randomnum");
        let percent = randomnum.1[0].as_f32().expect("randomnum is not a float");
        assert!((percent - 0.07).abs() < 0.001, "randomnum = {percent}");
        assert!(
            app.log
                .iter()
                .any(|line| line.text().contains("dry run") && line.text().contains("7%")),
            "the log did not name the roll it suppressed: {}",
            log_text(&app)
        );
    }

    #[test]
    fn a_clamped_roll_beeps_once() {
        let mut app = app();
        app.config.safety.notify_beep = true;
        app.config.safety.dry_run = false;
        app.armed = true;
        app.engine.set_armed(true);
        app.engine.set_hard_cap(20);
        feed(&mut app, "minroll", Arg::Float(0.95));
        feed(&mut app, "maxroll", Arg::Float(1.0));

        fire_roll(&mut app, 20, 1);
        assert_eq!(app.beep_events.len(), 1, "{:?}", app.beep_events);
        assert!(app.beep_events[0].contains("clamped"));
    }

    #[test]
    fn an_unclipped_roll_does_not_beep() {
        let mut app = app();
        app.config.safety.notify_beep = true;
        app.config.safety.dry_run = false;
        app.armed = true;
        app.engine.set_armed(true);
        feed(&mut app, "minroll", Arg::Float(0.05));
        feed(&mut app, "maxroll", Arg::Float(0.09));

        fire_roll(&mut app, 7, 1);
        assert!(app.beep_events.is_empty(), "{:?}", app.beep_events);
    }

    #[test]
    fn a_throttled_roll_never_beeps() {
        let mut app = app();
        app.config.safety.notify_beep = true;
        app.config.safety.dry_run = false;
        app.armed = true;
        app.engine.set_armed(true);
        app.engine.set_hard_cap(20);
        feed(&mut app, "minroll", Arg::Float(0.95));
        feed(&mut app, "maxroll", Arg::Float(1.0));
        // Four commands inside the minute: the next roll is rate-limited.
        for _ in 0..4 {
            app.sent_at.push_back(Instant::now());
        }

        fire_roll(&mut app, 20, 1);
        assert!(
            app.beep_events.is_empty(),
            "a rate-limited roll must only log: {:?}",
            app.beep_events
        );
        assert!(
            app.log
                .iter()
                .any(|line| line.text().contains("rate limit")),
            "{}",
            log_text(&app)
        );
    }

    #[test]
    fn a_poke_while_disarmed_beeps_in_a_live_mode_only() {
        let mut app = app();
        app.config.safety.notify_beep = true;

        feed(&mut app, "funtype", Arg::Int(1));
        feed(&mut app, "TouchPoint_0", Arg::Bool(true));
        assert_eq!(app.beep_events, vec!["poke while not armed".to_owned()]);

        app.beep_events.clear();
        feed(&mut app, "funtype", Arg::Int(2));
        feed(&mut app, "TouchPoint_0", Arg::Bool(false));
        feed(&mut app, "TouchPoint_0", Arg::Bool(true));
        assert!(
            app.beep_events.is_empty(),
            "idle is not a roll: {:?}",
            app.beep_events
        );
    }

    #[test]
    fn a_simulated_poke_never_beeps() {
        let mut app = app();
        app.config.safety.notify_beep = true;
        app.echo_guard = Some(Instant::now());

        feed(&mut app, "TouchPoint_0", Arg::Bool(true));
        assert!(app.beep_events.is_empty(), "{:?}", app.beep_events);
    }

    #[test]
    fn notify_beep_without_credentials_warns_instead_of_sending() {
        let mut app = app();
        app.config.safety.notify_beep = true;
        app.sync_notifier();

        assert!(app.notifier.is_none());
        assert!(
            app.log
                .iter()
                .any(|line| line.text().contains("notify beeps are off")),
            "{}",
            log_text(&app)
        );
    }

    #[test]
    fn the_idle_face_rotates_on_its_own_timer() {
        let (mut app, _peer) = live_app("face");
        app.face_rotated_at = Some(Instant::now() - Duration::from_secs(21));
        let before = app.face_rotated_at;

        app.push_state_bundle();
        assert!(
            app.face_rotated_at > before,
            "an untouched avatar never changed expression"
        );

        let fresh = app.face_rotated_at;
        app.push_state_bundle();
        assert_eq!(
            app.face_rotated_at, fresh,
            "the face rotated twice inside the 20 s window"
        );
    }
}
