//! Persistent settings.
//!
//! Two kinds of value live here, and they are not the same thing:
//!
//! - Live settings the user owns while the bridge runs (`account`, `safety`,
//!   `pishock`, `osc`).
//! - [`History`], a read-only record of what the collar said last session. It
//!   mirrors the legacy `ShockyVarPull.txt` one-for-one: rolls are percents,
//!   durations and cooldowns are seconds. Radials are converted at the OSC
//!   boundary, not here. History is the fallback the engine uses until the
//!   avatar reports its own radials, never an edit target.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use directories::ProjectDirs;
use serde::{Deserialize, Serialize};

pub const FILE_NAME: &str = "config.toml";

/// The developer cap on any command's duration, in seconds. PiShock accepts
/// more, but nothing this bridge rolls or accepts from the avatar goes above
/// it, and `max_duration_secs` cannot be raised past it.
pub const MAX_DURATION_SECS: i32 = 10;

/// The name the legacy settings file used. This string is what appears in the
/// PiShock operation log, so changing it is worth a warning.
pub const DEFAULT_NAME: &str = "VRCOSCSHOCK";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Config {
    pub account: Account,
    pub safety: Safety,
    pub pishock: PiShock,
    pub osc: Osc,
    pub history: History,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Account {
    pub apikey: String,
    pub username: String,
    /// Shown in the PiShock operation log.
    pub name: String,
    /// Share code, the legacy API's `Code` field.
    pub code: String,
}

impl Default for Account {
    fn default() -> Self {
        Self {
            apikey: String::new(),
            username: String::new(),
            name: DEFAULT_NAME.into(),
            code: String::new(),
        }
    }
}

/// What the collar was set to the last time the bridge ran.
///
/// Every field is written once, by `--import-legacy` or by the save that
/// follows a session, and then only read. The engine uses them as the fallback
/// band until the avatar's menu radials arrive over OSC; the status page shows
/// them faded, under Settings → Historical.
///
/// The TOML keys match the legacy `ShockyVarPull.txt`, so an old settings file
/// and a `config.toml` read the same words.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct History {
    /// The legacy master flag. Kept as a record only: arming is the
    /// bridge's power switch now, and is never persisted.
    pub gameon: bool,
    /// Roll band floor, percent.
    pub minroll: i32,
    /// Roll band ceiling, percent.
    pub maxroll: i32,
    /// Longest roll, seconds.
    pub duration: i32,
    /// Cooldown between commands, seconds.
    pub cooldownset: i32,
    /// 0 shock, 1 vibrate, 2 idle. The live value comes from `funtype`.
    pub funtype: u8,
    /// Intensity of the last roll, percent. Updated as commands fire.
    pub last_gamba_val: i32,
    /// Commands sent so far. Updated as commands fire.
    pub number_of_shocks: u32,
}

impl Default for History {
    fn default() -> Self {
        Self {
            gameon: false,
            minroll: 1,
            maxroll: 9,
            duration: 4,
            cooldownset: 10,
            funtype: 1,
            last_gamba_val: 0,
            number_of_shocks: 0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Osc {
    pub listen: String,
    pub send_to: String,
    /// Parameter namespace inside `/avatar/parameters/`.
    pub prefix: String,
}

impl Default for Osc {
    fn default() -> Self {
        Self {
            listen: "127.0.0.1:9001".into(),
            send_to: "127.0.0.1:9000".into(),
            prefix: "pishock/".into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Safety {
    pub dry_run: bool,
    pub hard_cap_percent: i32,
    pub max_duration_secs: i32,
    pub max_commands_per_minute: u32,
    pub require_power: bool,
    pub swap_modes: bool,
    /// Send a PiShock beep when a safety limit had to step in. The only
    /// PiShock send the bridge allows while it is not armed, and the only one
    /// `dry_run` does not stop. Off by default.
    pub notify_beep: bool,
    /// Acknowledgement for the "name is not VRCOSCSHOCK" banner.
    pub warn_name_override: bool,
}

impl Default for Safety {
    fn default() -> Self {
        Self {
            dry_run: true,
            hard_cap_percent: 20,
            max_duration_secs: 5,
            max_commands_per_minute: 4,
            require_power: true,
            swap_modes: false,
            notify_beep: false,
            warn_name_override: true,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Transport {
    BrokerV2,
    #[default]
    LegacyHttp,
}

impl Transport {
    pub fn label(self) -> &'static str {
        match self {
            Transport::BrokerV2 => "broker v2 (websocket)",
            Transport::LegacyHttp => "legacy http + share code",
        }
    }

    pub fn next(self) -> Self {
        match self {
            Transport::BrokerV2 => Transport::LegacyHttp,
            Transport::LegacyHttp => Transport::BrokerV2,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Protocol {
    #[default]
    V2,
    V1,
}

impl Protocol {
    pub fn label(self) -> &'static str {
        match self {
            Protocol::V2 => "v2",
            Protocol::V1 => "v1",
        }
    }

    pub fn next(self) -> Self {
        match self {
            Protocol::V2 => Protocol::V1,
            Protocol::V1 => Protocol::V2,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PiShock {
    pub transport: Transport,
    /// Escape hatch: the broker is documented as under construction.
    pub broker_protocol: Protocol,
}

impl Default for PiShock {
    fn default() -> Self {
        Self {
            transport: Transport::default(),
            broker_protocol: Protocol::V2,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    Warn,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    pub severity: Severity,
    pub message: String,
}

impl Problem {
    pub fn label(&self) -> &'static str {
        match self.severity {
            Severity::Warn => "warn",
            Severity::Error => "error",
        }
    }
}

impl Config {
    pub fn default_path() -> Result<PathBuf> {
        Ok(Self::config_dir()?.join(FILE_NAME))
    }

    /// The platform's config directory: `~/.config/shocky-bridge` on Linux.
    pub fn config_dir() -> Result<PathBuf> {
        let dirs = ProjectDirs::from("dev", "shocky", "shocky-bridge")
            .context("could not resolve a config directory for this platform")?;
        Ok(dirs.config_dir().to_owned())
    }

    /// Where the stored session logs live: one file per local day under
    /// `<config dir>/logs`.
    pub fn log_dir() -> Result<PathBuf> {
        Ok(Self::config_dir()?.join("logs"))
    }

    pub fn to_toml(&self) -> Result<String> {
        toml::to_string_pretty(self).context("could not serialise config")
    }

    pub fn load(path: &Path) -> Result<Self> {
        let text = fs::read_to_string(path)
            .with_context(|| format!("could not read {}", path.display()))?;
        Self::parse(&text).with_context(|| format!("could not parse {}", path.display()))
    }

    /// Parse a config, folding the pre-`[history]` `[game]` and `[stats]`
    /// tables into `[history]` first.
    fn parse(text: &str) -> Result<Self> {
        let mut table: toml::Table = toml::from_str(text).context("not valid TOML")?;
        migrate_legacy_sections(&mut table);
        toml::Value::Table(table)
            .try_into()
            .context("config does not match the expected shape")
    }

    /// Load, or write out the defaults and return those. The flag says whether
    /// a file was created.
    pub fn load_or_create(path: &Path) -> Result<(Self, bool)> {
        if path.exists() {
            Ok((Self::load(path)?, false))
        } else {
            let config = Self::default();
            config.save(path)?;
            Ok((config, true))
        }
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)
                .with_context(|| format!("could not create {}", parent.display()))?;
        }
        fs::write(path, self.to_toml()?)
            .with_context(|| format!("could not write {}", path.display()))?;
        restrict_permissions(path);
        Ok(())
    }

    /// Parse the legacy `ShockyVarPull.txt`. Unknown keys are
    /// ignored so a future version of that file does not fail the import.
    pub fn import_legacy(text: &str) -> Result<Self> {
        let mut config = Self::default();

        for raw in text.lines() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let key = key.trim();
            let value = value.trim().trim_matches('"').trim();

            match key {
                "APIKEY" => config.account.apikey = value.to_owned(),
                "USERNAME" => config.account.username = value.to_owned(),
                "NAME" => config.account.name = value.to_owned(),
                // Oddly named in the legacy file: this is the share code.
                "touchpoints" => config.account.code = value.to_owned(),
                "GAMEON" => config.history.gameon = parse_bool(value)?,
                "minroll" => config.history.minroll = parse_i32(value)?,
                "maxroll" => config.history.maxroll = parse_i32(value)?,
                "duration" => config.history.duration = parse_i32(value)?,
                "cooldownset" => config.history.cooldownset = parse_i32(value)?,
                "funTPtype" => config.history.funtype = parse_i32(value)?.clamp(0, 2) as u8,
                "LastGambaVal" => config.history.last_gamba_val = parse_i32(value)?,
                "NumberofShocks" => {
                    config.history.number_of_shocks = parse_i32(value)?.max(0) as u32;
                }
                _ => {}
            }
        }

        Ok(config)
    }

    pub fn validate(&self) -> Vec<Problem> {
        let mut problems = Vec::new();

        // History is the fallback band, so a broken value there is still a
        // broken roll before the avatar reports its own radials. An inverted
        // band is repaired rather than fatal: the floor drops to 1 %, the
        // avatar's ceiling stands, and the log says so.
        let history = &self.history;
        if history.minroll > history.maxroll {
            problems.push(Problem {
                severity: Severity::Warn,
                message: format!(
                    "minroll {}% is above maxroll {}%; the floor drops to 1%",
                    history.minroll, history.maxroll
                ),
            });
        }
        if history.minroll < 1 || history.maxroll > 100 {
            problems.push(Problem {
                severity: Severity::Error,
                message: "rolls must sit inside 1..=100 percent".into(),
            });
        }
        if !(1..=MAX_DURATION_SECS).contains(&history.duration) {
            problems.push(Problem {
                severity: Severity::Error,
                message: format!("duration must sit inside 1..={MAX_DURATION_SECS} seconds"),
            });
        }
        if history.funtype > 2 {
            problems.push(Problem {
                severity: Severity::Error,
                message: "funtype must be 0, 1 or 2".into(),
            });
        }
        if history.cooldownset < 0 {
            problems.push(Problem {
                severity: Severity::Error,
                message: "cooldown cannot be negative".into(),
            });
        }
        if self.safety.hard_cap_percent < 1 || self.safety.hard_cap_percent > 100 {
            problems.push(Problem {
                severity: Severity::Error,
                message: "hard_cap_percent must sit inside 1..=100".into(),
            });
        }
        if !(1..=MAX_DURATION_SECS).contains(&self.safety.max_duration_secs) {
            problems.push(Problem {
                severity: Severity::Error,
                message: format!(
                    "max_duration_secs must sit inside 1..={MAX_DURATION_SECS} seconds"
                ),
            });
        }
        if self.safety.max_commands_per_minute < 1 {
            problems.push(Problem {
                severity: Severity::Error,
                message: "max_commands_per_minute must be at least 1".into(),
            });
        }
        for (field, value) in [
            ("osc.listen", &self.osc.listen),
            ("osc.send_to", &self.osc.send_to),
        ] {
            if value.parse::<std::net::SocketAddr>().is_err() {
                problems.push(Problem {
                    severity: Severity::Error,
                    message: format!("{field} is not a socket address: {value:?}"),
                });
            }
        }

        if self.account.username.trim().is_empty() || self.account.apikey.trim().is_empty() {
            problems.push(Problem {
                severity: Severity::Warn,
                message: "username or API key is empty; PiShock calls will fail".into(),
            });
        }
        if self.pishock.transport == Transport::LegacyHttp && self.account.code.trim().is_empty() {
            problems.push(Problem {
                severity: Severity::Warn,
                message: "legacy transport needs a share code".into(),
            });
        }
        if self.history.duration > self.safety.max_duration_secs {
            problems.push(Problem {
                severity: Severity::Warn,
                message: format!(
                    "duration {}s exceeds the {}s cap and will be clamped",
                    self.history.duration, self.safety.max_duration_secs
                ),
            });
        }
        if self.safety.notify_beep
            && (self.account.username.trim().is_empty()
                || self.account.apikey.trim().is_empty()
                || self.account.code.trim().is_empty())
        {
            problems.push(Problem {
                severity: Severity::Warn,
                message: "notify_beep needs a username, API key and share code".into(),
            });
        }
        if self.history.maxroll > self.safety.hard_cap_percent {
            problems.push(Problem {
                severity: Severity::Warn,
                message: format!(
                    "maxroll {}% is above the {}% hard cap and will be clamped",
                    self.history.maxroll, self.safety.hard_cap_percent
                ),
            });
        }
        if !self.safety.require_power {
            problems.push(Problem {
                severity: Severity::Warn,
                message: "require_power is off: commands can fire while the collar is asleep"
                    .into(),
            });
        }

        problems
    }

    pub fn errors(&self) -> usize {
        self.validate()
            .iter()
            .filter(|p| p.severity == Severity::Error)
            .count()
    }
}

/// Fold a pre-`[history]` file into the new shape: `[game]` and `[stats]`
/// held exactly the values that are now history, so a file from the previous
/// build keeps its roll band and counters instead of silently resetting.
fn migrate_legacy_sections(table: &mut toml::Table) {
    let mut history = match table.remove("history") {
        Some(toml::Value::Table(history)) => history,
        Some(other) => {
            table.insert("history".into(), other);
            return;
        }
        None => toml::Table::new(),
    };

    let mut moved = false;
    if let Some(toml::Value::Table(game)) = table.remove("game") {
        for (old, new) in [
            ("game_on", "gameon"),
            ("min_roll", "minroll"),
            ("max_roll", "maxroll"),
            ("duration", "duration"),
            ("cooldown_set", "cooldownset"),
            ("mode", "funtype"),
        ] {
            if let Some(value) = game.get(old)
                && !history.contains_key(new)
            {
                history.insert(new.into(), value.clone());
            }
        }
        moved = true;
    }
    if let Some(toml::Value::Table(stats)) = table.remove("stats") {
        for key in ["last_gamba_val", "number_of_shocks"] {
            if let Some(value) = stats.get(key)
                && !history.contains_key(key)
            {
                history.insert(key.into(), value.clone());
            }
        }
        moved = true;
    }

    if moved || !history.is_empty() {
        table.insert("history".into(), toml::Value::Table(history));
    }
}

fn parse_bool(raw: &str) -> Result<bool> {
    match raw.to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" => Ok(true),
        "false" | "0" | "no" => Ok(false),
        other => bail!("expected a boolean, found {other:?}"),
    }
}

fn parse_i32(raw: &str) -> Result<i32> {
    if let Ok(value) = raw.parse::<i32>() {
        return Ok(value);
    }
    if let Ok(value) = raw.parse::<f64>() {
        return Ok(value.round() as i32);
    }
    bail!("expected a number, found {raw:?}")
}

#[cfg(unix)]
fn restrict_permissions(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
}

#[cfg(not(unix))]
fn restrict_permissions(_path: &Path) {}

#[cfg(test)]
mod tests {
    use super::*;

    const LEGACY: &str = r#"#####################
# change these values#
#####################

APIKEY = OOO6666O-0000-0000-0000-OOOOOOOOOOOO
USERNAME = yourpishockaccountusername
NAME = VRCOSCSHOCK

touchpoints = 0000dd0000d

######################
# Don't change Below #
######################

#DEFAULTS/UPDATED FROM LAST INSTANCE
GAMEON = False
maxroll = 9
minroll = 1
duration = 4
cooldownset = 10
funTPtype = 1

#Tracking Values
LastGambaVal = 0
NumberofShocks = 0

#END
"#;

    fn temp_path(tag: &str) -> PathBuf {
        let mut path = std::env::temp_dir();
        path.push(format!(
            "shocky-bridge-test-{}-{tag}.toml",
            std::process::id()
        ));
        let _ = fs::remove_file(&path);
        path
    }

    #[test]
    fn defaults_match_the_original_numbers() {
        let config = Config::default();
        assert_eq!(config.history.minroll, 1);
        assert_eq!(config.history.maxroll, 9);
        assert_eq!(config.history.duration, 4);
        assert_eq!(config.history.cooldownset, 10);
        assert_eq!(config.history.funtype, 1);
        assert!(!config.history.gameon);
        assert!(config.safety.dry_run);
        assert_eq!(config.account.name, "VRCOSCSHOCK");
    }

    #[test]
    fn the_default_transport_is_the_http_one() {
        // The broker's documented discovery host is gone, so a fresh config
        // should not start there.
        assert_eq!(Config::default().pishock.transport, Transport::LegacyHttp);
        assert_eq!(Transport::default(), Transport::LegacyHttp);
    }

    #[test]
    fn toml_round_trips() {
        let config = Config::default();
        let text = config.to_toml().unwrap();
        let parsed: Config = toml::from_str(&text).unwrap();
        assert_eq!(parsed, config);
    }

    #[test]
    fn a_partial_file_keeps_the_other_defaults() {
        let parsed: Config = toml::from_str("[history]\nmaxroll = 12\n").unwrap();
        assert_eq!(parsed.history.maxroll, 12);
        assert_eq!(parsed.history.minroll, 1);
        assert_eq!(parsed.osc.prefix, "pishock/");
    }

    #[test]
    fn the_previous_game_and_stats_sections_become_history() {
        let text = r#"
[account]
name = "VRCOSCSHOCK"

[game]
game_on = true
mode = 0
min_roll = 3
max_roll = 14
duration = 6
cooldown_set = 25

[stats]
last_gamba_val = 11
number_of_shocks = 42
"#;
        let config = Config::parse(text).unwrap();
        assert_eq!(config.history.minroll, 3);
        assert_eq!(config.history.maxroll, 14);
        assert_eq!(config.history.duration, 6);
        assert_eq!(config.history.cooldownset, 25);
        assert_eq!(config.history.funtype, 0);
        assert!(config.history.gameon);
        assert_eq!(config.history.last_gamba_val, 11);
        assert_eq!(config.history.number_of_shocks, 42);

        // The old tables are gone from what we would write back.
        let text = config.to_toml().unwrap();
        assert!(!text.contains("[game]"), "{text}");
        assert!(!text.contains("[stats]"), "{text}");
        assert!(text.contains("[history]"), "{text}");
    }

    #[test]
    fn a_history_table_wins_over_leftovers_from_the_old_shape() {
        let text = r#"
[game]
max_roll = 90

[history]
maxroll = 7
"#;
        assert_eq!(Config::parse(text).unwrap().history.maxroll, 7);
    }

    #[test]
    fn imports_the_original_settings_file() {
        let config = Config::import_legacy(LEGACY).unwrap();
        assert_eq!(
            config.account.apikey,
            "OOO6666O-0000-0000-0000-OOOOOOOOOOOO"
        );
        assert_eq!(config.account.username, "yourpishockaccountusername");
        assert_eq!(config.account.name, "VRCOSCSHOCK");
        assert_eq!(config.account.code, "0000dd0000d");
        assert!(!config.history.gameon);
        assert_eq!(config.history.minroll, 1);
        assert_eq!(config.history.maxroll, 9);
        assert_eq!(config.history.duration, 4);
        assert_eq!(config.history.cooldownset, 10);
        assert_eq!(config.history.funtype, 1);
        assert_eq!(config.history.number_of_shocks, 0);
    }

    #[test]
    fn import_tolerates_python_booleans_and_quotes() {
        let config =
            Config::import_legacy("GAMEON = \"True\"\ntouchpoints = 17519CD8GAP\n").unwrap();
        assert!(config.history.gameon);
        assert_eq!(config.account.code, "17519CD8GAP");
    }

    #[test]
    fn default_config_is_valid() {
        assert!(
            Config::default()
                .validate()
                .iter()
                .all(|p| p.severity != Severity::Error)
        );
    }

    #[test]
    fn an_inverted_roll_band_is_repaired_not_rejected() {
        let mut config = Config::default();
        config.history.minroll = 9;
        config.history.maxroll = 3;
        let problems = config.validate();
        assert!(
            problems
                .iter()
                .any(|p| p.severity == Severity::Warn && p.message.contains("minroll 9%")),
            "{problems:?}"
        );
        assert!(
            problems.iter().all(|p| p.severity != Severity::Error),
            "an inverted band is no longer fatal: {problems:?}"
        );
    }

    #[test]
    fn an_equal_roll_band_is_legal() {
        let mut config = Config::default();
        config.history.minroll = 9;
        config.history.maxroll = 9;
        assert!(
            config
                .validate()
                .iter()
                .all(|p| p.severity != Severity::Error)
        );
    }

    #[test]
    fn the_duration_cap_cannot_exceed_the_developer_cap() {
        let mut config = Config::default();
        config.safety.max_duration_secs = MAX_DURATION_SECS + 1;
        assert!(
            config
                .validate()
                .iter()
                .any(|p| p.severity == Severity::Error && p.message.contains("max_duration_secs"))
        );
    }

    #[test]
    fn catches_a_bad_socket_address() {
        let mut config = Config::default();
        config.osc.listen = "not an address".into();
        assert!(config.errors() >= 1);
    }

    #[test]
    fn saves_and_loads() {
        let path = temp_path("round-trip");
        let mut config = Config::default();
        config.account.code = "17519CD8GAP".into();
        config.history.maxroll = 14;
        config.save(&path).unwrap();

        let loaded = Config::load(&path).unwrap();
        assert_eq!(loaded, config);
        let _ = fs::remove_file(&path);
    }
    #[test]
    fn creates_a_missing_file() {
        let path = temp_path("create");
        let (config, created) = Config::load_or_create(&path).unwrap();
        assert!(created);
        assert_eq!(config, Config::default());
        assert!(path.exists());
        let (again, created) = Config::load_or_create(&path).unwrap();
        assert!(!created);
        assert_eq!(again, config);
        let _ = fs::remove_file(&path);
    }
}
