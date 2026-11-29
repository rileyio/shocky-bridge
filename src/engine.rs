//! The automatic roll engine.
//!
//! M3: when the bridge is armed and the collar is awake, a real contact pulse
//! (`TouchPoint_0` rising edge from VRChat — never one of our own simulated
//! pokes) rolls a PiShock command with the same shape as the avatar's own
//! companion:
//!
//! - `intensity` rolled uniformly inside the *effective* band: the avatar's
//!   `minroll`/`maxroll`, repaired when they conflict and truncated by the
//!   hard cap (see [`Band`])
//! - `duration = rand(1, min(duration, max_duration_secs))` seconds
//! - a 1.7 s pause before the command
//! - then the command, `randomnum = intensity / 100`, sleep `cooldownset`,
//!   and `cooldownbool = false`
//!
//! The band is computed once, in [`Engine::effective_band`], and used by both
//! the roll and the app's ten-second push: what the avatar displays and what
//! the collar does cannot disagree. The same is true of the duration.
//!
//! The roll inputs are live: the avatar's menu radials overwrite them as they
//! arrive, and the historical band is only the starting point.
//!
//! [`Mode`] decides what a trigger does. `funtype` 0 shocks, 1 vibrates, and 2
//! is idle: a poke in idle rolls nothing and only reports that idle is what it
//! is. `swap_modes` flips 0 and 1 for avatars whose sprites are inverted
//! against the command; it never turns idle into anything.
//!
//! The engine re-pushes the whole parameter state every ten seconds so the
//! avatar's display cannot drift.

use std::time::{Duration, Instant};

use crate::config::MAX_DURATION_SECS;
use crate::pishock::{Command, Op};

/// The pause between a contact pulse and the command.
const PRE_SHOCK_PAUSE: Duration = Duration::from_millis(1700);

/// How often the engine re-pushes the whole parameter state. The app reuses
/// this cadence for the closed gate it holds while disarmed.
pub(crate) const STATE_PUSH: Duration = Duration::from_secs(10);

/// What a trigger should do, straight off `funtype`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Shock,
    Vibrate,
    Idle,
}

impl Mode {
    pub fn from_int(value: i32) -> Self {
        match value {
            0 => Mode::Shock,
            1 => Mode::Vibrate,
            _ => Mode::Idle,
        }
    }

    pub fn as_int(self) -> i32 {
        match self {
            Mode::Shock => 0,
            Mode::Vibrate => 1,
            Mode::Idle => 2,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Mode::Shock => "shock",
            Mode::Vibrate => "vibrate",
            Mode::Idle => "idle",
        }
    }

    /// The command this mode sends, before `swap_modes`.
    pub fn op(self) -> Option<Op> {
        match self {
            Mode::Shock => Some(Op::Shock),
            Mode::Vibrate => Some(Op::Vibrate),
            Mode::Idle => None,
        }
    }
}

/// Why the band a roll uses is not the band the avatar asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BandRepair {
    /// `minroll` was above `maxroll`. The floor drops to 1 % and the avatar's
    /// ceiling stands; the conflict is logged.
    MinAboveMax,
    /// The floor sat above the hard cap, so no band was left. The floor drops
    /// to 1 % under the cap; the emptiness is logged.
    MinAboveCap,
}

/// The band a roll actually uses, after the repair rules and the hard cap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Band {
    /// Lowest value a roll can produce, percent.
    pub lo: i32,
    /// Highest value a roll can produce, percent. Never above the hard cap.
    pub hi: i32,
    /// What had to change, if anything.
    pub repair: Option<BandRepair>,
    /// The avatar's own values, before any repair, for the log line.
    pub raw_min: i32,
    pub raw_max: i32,
}

impl Band {
    /// True when the avatar's band was narrowed or repaired to make it safe.
    pub fn is_clipped(&self) -> bool {
        self.repair.is_some() || self.hi < self.raw_max
    }
}

/// A deterministic, dependency-free PRNG. Same style as the codec's smear
/// test: xorshift64, good enough for rolls, exact under a fixed seed.
pub struct Xorshift(u64);

impl Xorshift {
    pub fn new(seed: u64) -> Self {
        // Zero is a fixed point of the generator below; never allow it.
        Self(seed.max(1))
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    /// A uniform value in `0..bound`. The modulo bias is about one percent at
    /// the largest bound used here and irrelevant for a shock roll.
    pub fn below(&mut self, bound: u64) -> u64 {
        if bound <= 1 {
            return 0;
        }
        self.next_u64() % bound
    }
}

/// What the engine wants the app to do about a roll.
#[derive(Debug, Clone, PartialEq)]
pub enum EngineAction {
    /// Send this command through the PiShock client, all gates passed.
    Fire(Command),
    /// A poke arrived while `funtype` says idle: report it, send nothing.
    Idle,
    /// Write `cooldownbool = true` now.
    SetCooldownBool,
    /// Write `cooldownbool = false` at this instant.
    ClearCooldownBool(Instant),
    /// Re-push all eleven parameters.
    PushState,
}

#[derive(Debug)]
struct PendingShock {
    due: Instant,
    command: Command,
}

pub struct Engine {
    rng: Xorshift,
    armed: bool,
    powered: bool,
    /// The avatar's `require_power` setting: when true, a sleeping collar
    /// (`onoroff = false`) blocks every roll.
    require_power: bool,
    mode: Mode,
    swap: bool,
    hard_cap: u8,
    min_roll: i32,
    max_roll: i32,
    duration: i32,
    max_duration: i32,
    cooldown_secs: u64,
    last_push: Option<Instant>,
    pending_shock: Option<PendingShock>,
    cooldown_bool_clear_due: Option<Instant>,
    /// A poke that arrived in idle mode and has not been reported yet.
    idle_poke: bool,
    /// Test hook: how many commands the engine has fired.
    fires: u32,
}

impl Engine {
    pub fn new(
        seed: u64,
        mode: Mode,
        min_roll: i32,
        max_roll: i32,
        duration: i32,
        cooldown_set: i32,
    ) -> Self {
        Self {
            rng: Xorshift::new(seed),
            armed: false,
            powered: true,
            require_power: true,
            mode,
            swap: false,
            hard_cap: 20,
            // The constructor is a boundary too: a hand-edited history must
            // not seed the engine outside the rules.
            min_roll: min_roll.clamp(1, 100),
            max_roll: max_roll.clamp(1, 100),
            duration: duration.clamp(1, MAX_DURATION_SECS),
            max_duration: MAX_DURATION_SECS,
            cooldown_secs: cooldown_set.max(0) as u64,
            last_push: None,
            pending_shock: None,
            cooldown_bool_clear_due: None,
            idle_poke: false,
            fires: 0,
        }
    }

    pub fn set_armed(&mut self, armed: bool) {
        self.armed = armed;
        if !armed {
            // Disarming must never leave a shock waiting to fire.
            self.pending_shock = None;
            self.cooldown_bool_clear_due = None;
            self.idle_poke = false;
        }
    }

    pub fn set_powered(&mut self, on: bool) {
        self.powered = on;
    }

    pub fn set_require_power(&mut self, require: bool) {
        self.require_power = require;
    }

    pub fn set_mode(&mut self, mode: Mode) {
        if mode == Mode::Idle {
            // Switching to idle mid-pause must not send what was rolled.
            self.pending_shock = None;
        }
        self.mode = mode;
    }

    pub fn mode(&self) -> Mode {
        self.mode
    }

    pub fn set_swap(&mut self, swap: bool) {
        self.swap = swap;
    }

    pub fn set_hard_cap(&mut self, cap: i32) {
        self.hard_cap = cap.clamp(1, 100) as u8;
    }

    /// The avatar's `minroll` radial, in percent.
    pub fn set_min_roll(&mut self, percent: i32) {
        self.min_roll = percent.clamp(1, 100);
    }

    /// The avatar's `maxroll` radial, in percent.
    pub fn set_max_roll(&mut self, percent: i32) {
        self.max_roll = percent.clamp(1, 100);
    }

    /// The avatar's `duration` radial, in seconds. The developer cap applies
    /// at this boundary, so a radial above 1.0 can never become 11 s.
    pub fn set_duration(&mut self, seconds: i32) {
        self.duration = seconds.clamp(1, MAX_DURATION_SECS);
    }

    /// The avatar's `cooldownset` radial, in seconds.
    pub fn set_cooldown(&mut self, seconds: i32) {
        self.cooldown_secs = seconds.max(0) as u64;
    }

    /// The safety cap on duration. A live radial cannot raise a roll above it,
    /// and it cannot be raised past the developer cap either.
    pub fn set_max_duration(&mut self, seconds: i32) {
        self.max_duration = seconds.clamp(1, MAX_DURATION_SECS);
    }

    pub fn cooldown_secs(&self) -> u64 {
        self.cooldown_secs
    }

    pub fn hard_cap(&self) -> i32 {
        i32::from(self.hard_cap)
    }

    #[cfg(test)]
    pub fn min_roll(&self) -> i32 {
        self.min_roll
    }

    #[cfg(test)]
    pub fn max_roll(&self) -> i32 {
        self.max_roll
    }

    pub fn max_duration(&self) -> i32 {
        self.max_duration
    }

    /// The band a roll uses: the avatar's values, repaired when they conflict
    /// and truncated by the hard cap. This is the single source of truth for
    /// both the roll and what the app writes back to the avatar.
    pub fn effective_band(&self) -> Band {
        let raw_min = self.min_roll.clamp(1, 100);
        let raw_max = self.max_roll.clamp(1, 100);

        // An inverted band is repaired, not refused: the floor drops to the
        // safe minimum and the avatar's ceiling stands.
        let (mut lo, mut hi, mut repair) = if raw_min > raw_max {
            (1, raw_max, Some(BandRepair::MinAboveMax))
        } else {
            (raw_min, raw_max, None)
        };

        // The cap only ever truncates the top. It never pins the band.
        hi = hi.min(self.hard_cap());

        // A floor above the cap leaves nothing: the cap wins the top and the
        // floor drops, so the roll is still a roll.
        if hi < lo {
            lo = 1;
            repair = Some(BandRepair::MinAboveCap);
        }

        Band {
            lo,
            hi,
            repair,
            raw_min,
            raw_max,
        }
    }

    /// The longest duration a roll may use: the avatar's radial, capped by
    /// `max_duration_secs`.
    pub fn effective_duration(&self) -> i32 {
        self.duration.min(self.max_duration)
    }

    /// True when a safety cap shortened the avatar's duration.
    pub fn duration_clamped(&self) -> bool {
        self.effective_duration() < self.duration
    }

    pub fn duration(&self) -> i32 {
        self.duration
    }

    /// The command this mode sends right now, after `swap_modes`.
    pub fn op(&self) -> Option<Op> {
        match (self.mode.op()?, self.swap) {
            (Op::Shock, true) => Some(Op::Vibrate),
            (Op::Vibrate, true) => Some(Op::Shock),
            (op, _) => Some(op),
        }
    }

    /// Drop a scheduled shock and any pending cooldown clear. Called on
    /// disarm: a command that lost its arm while waiting must never fire.
    pub fn cancel_pending(&mut self) {
        self.pending_shock = None;
        self.cooldown_bool_clear_due = None;
        self.idle_poke = false;
    }

    #[cfg(test)]
    pub fn fires(&self) -> u32 {
        self.fires
    }

    /// The idle face the avatar shows between rolls, 0..=3.
    pub fn roll_face(&mut self) -> i32 {
        self.rng.below(4) as i32
    }

    /// One contact pulse from the avatar. Real pokes only: the echo guard in
    /// the app keeps our own simulated pokes away from here.
    pub fn on_touch(&mut self, pressed: bool, at: Instant) {
        if !pressed || !self.armed {
            return;
        }
        if self.require_power && !self.powered {
            return;
        }
        if self.mode == Mode::Idle {
            self.idle_poke = true;
            return;
        }
        if self.pending_shock.is_some() {
            return;
        }

        let intensity = self.roll_intensity();
        let duration = self.roll_duration();
        let Some(op) = self.op() else {
            return;
        };
        self.pending_shock = Some(PendingShock {
            due: at + PRE_SHOCK_PAUSE,
            command: Command {
                op,
                intensity,
                duration_secs: duration,
            },
        });
    }

    fn roll_intensity(&mut self) -> u8 {
        // The band is already safe: floor at 1 %, ceiling at the cap. Roll
        // inside it rather than rolling wide and pinning the result.
        let band = self.effective_band();
        let span = (band.hi - band.lo + 1) as u64;
        (band.lo + self.rng.below(span) as i32) as u8
    }

    fn roll_duration(&mut self) -> u8 {
        // The roll is `randint(1, duration)` inclusive; the safety cap
        // truncates the ceiling rather than replacing the roll.
        let ceiling = self.effective_duration().max(1);
        1 + self.rng.below(ceiling as u64) as u8
    }

    /// Advance the engine. Returns the actions the app should perform.
    pub fn tick(&mut self, now: Instant) -> Vec<EngineAction> {
        let mut actions = Vec::new();

        // `require_power` is the only thing that can allow a roll while the
        // collar says it is asleep. The state push still belongs to a powered
        // session; only firing uses the wider gate.
        let can_fire = self.armed && (self.powered || !self.require_power);

        if self.armed && self.powered {
            match self.last_push {
                // Baseline: the app pushes the initial state itself, so the
                // engine's first job is only to start the ten-second clock.
                None => self.last_push = Some(now),
                Some(t) if now.duration_since(t) >= STATE_PUSH => {
                    actions.push(EngineAction::PushState);
                    self.last_push = Some(now);
                }
                Some(_) => {}
            }
        }

        if can_fire {
            if self.idle_poke {
                self.idle_poke = false;
                actions.push(EngineAction::Idle);
            }

            if let Some(shock) = self.pending_shock.take_if(|s| s.due <= now) {
                let command = shock.command;
                actions.push(EngineAction::Fire(command));
                actions.push(EngineAction::SetCooldownBool);
                let clear_at = now + Duration::from_secs(self.cooldown_secs);
                actions.push(EngineAction::ClearCooldownBool(clear_at));
                self.cooldown_bool_clear_due = Some(clear_at);
                self.fires += 1;
            }
        }

        if let Some(due) = self.cooldown_bool_clear_due
            && now >= due
        {
            actions.push(EngineAction::ClearCooldownBool(due));
            self.cooldown_bool_clear_due = None;
        }

        actions
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn engine() -> Engine {
        Engine::new(0x5eed, Mode::Shock, 1, 9, 4, 10)
    }

    fn fired(actions: &[EngineAction]) -> Option<Command> {
        actions.iter().find_map(|action| match action {
            EngineAction::Fire(command) => Some(command.clone()),
            _ => None,
        })
    }

    #[test]
    fn never_fires_when_disarmed() {
        let mut engine = engine();
        engine.set_armed(false);
        engine.set_powered(true);

        let actions = engine.tick(Instant::now());
        assert!(actions.is_empty(), "disarmed engine produced actions");
        assert_eq!(engine.fires(), 0);
    }

    #[test]
    fn idle_mode_reports_the_poke_and_sends_nothing() {
        let mut engine = engine();
        engine.set_armed(true);
        engine.set_powered(true);
        engine.set_mode(Mode::Idle);

        let start = Instant::now();
        engine.on_touch(true, start);
        let actions = engine.tick(start);
        assert!(actions.contains(&EngineAction::Idle), "{actions:?}");
        assert_eq!(fired(&actions), None, "idle must not send a command");

        let later = engine.tick(start + PRE_SHOCK_PAUSE + Duration::from_secs(1));
        assert_eq!(fired(&later), None, "idle scheduled something late");
        assert_eq!(engine.fires(), 0);
        // Reported once per poke, not once per tick.
        assert!(!engine.tick(start).contains(&EngineAction::Idle));
    }

    #[test]
    fn vibrate_mode_sends_a_vibrate() {
        let mut engine = engine();
        engine.set_armed(true);
        engine.set_powered(true);
        engine.set_mode(Mode::Vibrate);

        let start = Instant::now();
        engine.on_touch(true, start);
        let actions = engine.tick(start + PRE_SHOCK_PAUSE);
        let command = fired(&actions).expect("no command after the pause");
        assert_eq!(
            command.op,
            Op::Vibrate,
            "vibrate mode sent {:?}",
            command.op
        );
    }

    #[test]
    fn shock_mode_still_sends_a_shock() {
        let mut engine = engine();
        engine.set_armed(true);
        engine.set_powered(true);

        let start = Instant::now();
        engine.on_touch(true, start);
        let command = fired(&engine.tick(start + PRE_SHOCK_PAUSE)).expect("no command");
        assert_eq!(command.op, Op::Shock);
    }

    #[test]
    fn swap_modes_flips_shock_and_vibrate_only() {
        let mut engine = engine();
        engine.set_armed(true);
        engine.set_powered(true);
        engine.set_swap(true);

        let start = Instant::now();
        engine.on_touch(true, start);
        let swapped = fired(&engine.tick(start + PRE_SHOCK_PAUSE)).expect("no command");
        assert_eq!(swapped.op, Op::Vibrate, "swap did not flip shock");

        let mut engine = Engine::new(0x5eed, Mode::Vibrate, 1, 9, 4, 10);
        engine.set_armed(true);
        engine.set_swap(true);
        engine.on_touch(true, start);
        let swapped = fired(&engine.tick(start + PRE_SHOCK_PAUSE)).expect("no command");
        assert_eq!(swapped.op, Op::Shock, "swap did not flip vibrate");

        let mut engine = Engine::new(0x5eed, Mode::Idle, 1, 9, 4, 10);
        engine.set_armed(true);
        engine.set_swap(true);
        engine.on_touch(true, start);
        assert_eq!(fired(&engine.tick(start + PRE_SHOCK_PAUSE)), None);
    }

    #[test]
    fn never_fires_when_the_collar_is_asleep() {
        let mut engine = engine();
        engine.set_armed(true);
        engine.set_powered(false);

        let start = Instant::now();
        engine.on_touch(true, start);
        let actions = engine.tick(start + PRE_SHOCK_PAUSE + Duration::from_secs(1));
        assert!(
            !actions
                .iter()
                .any(|action| matches!(action, EngineAction::Fire(_))),
            "require_power: nothing fires while onoroff is false"
        );
    }

    #[test]
    fn require_power_off_lets_a_sleeping_collar_fire() {
        let mut engine = engine();
        engine.set_armed(true);
        engine.set_powered(false);
        engine.set_require_power(false);

        let start = Instant::now();
        engine.on_touch(true, start);
        let actions = engine.tick(start + PRE_SHOCK_PAUSE + Duration::from_secs(1));
        assert!(
            fired(&actions).is_some(),
            "require_power off should allow a roll while onoroff is false: {actions:?}"
        );
    }

    #[test]
    fn fires_after_the_pre_shock_pause() {
        let mut engine = engine();
        engine.set_armed(true);
        engine.set_powered(true);

        let start = Instant::now();
        engine.on_touch(true, start);
        assert!(engine.tick(start).is_empty(), "nothing is due immediately");

        let actions = engine.tick(start + PRE_SHOCK_PAUSE);
        let fire = fired(&actions).expect("no command was rolled after the pause");
        assert_eq!(engine.fires(), 1);
        assert!(
            (engine.min_roll..=engine.max_roll).contains(&(fire.intensity as i32)),
            "intensity {} outside {}..={}",
            fire.intensity,
            engine.min_roll,
            engine.max_roll
        );
        assert!(
            (1..=engine.duration.max(1)).contains(&(fire.duration_secs as i32)),
            "duration {} outside 1..={}",
            fire.duration_secs,
            engine.duration.max(1)
        );
    }

    #[test]
    fn intensity_and_duration_respect_the_caps() {
        // A floor above the cap leaves no band: the cap wins the top and the
        // floor drops, so the roll stays a roll instead of pinning at 20.
        let mut engine = Engine::new(0x5eed, Mode::Shock, 95, 100, 4, 10);
        engine.set_armed(true);
        engine.set_powered(true);
        engine.set_hard_cap(20);

        let start = Instant::now();
        engine.on_touch(true, start);
        let _ = engine.tick(start);
        let fire = fired(&engine.tick(start + PRE_SHOCK_PAUSE)).expect("the tick fired");
        assert!(
            fire.intensity <= 20,
            "intensity {} broke the {} % hard cap",
            fire.intensity,
            engine.hard_cap()
        );
        assert_eq!(
            engine.effective_band().repair,
            Some(BandRepair::MinAboveCap),
            "the empty band was not reported"
        );
    }

    fn band_of(min: i32, max: i32, cap: i32) -> Band {
        let mut engine = Engine::new(0x5eed, Mode::Shock, min, max, 4, 10);
        engine.set_hard_cap(cap);
        engine.effective_band()
    }

    #[test]
    fn the_band_repairs_and_caps_in_a_fixed_order() {
        // (minroll, maxroll, cap) -> (lo, hi, repair)
        let cases = [
            (10, 25, 20, 10, 20, None),
            (10, 25, 100, 10, 25, None),
            (50, 30, 100, 1, 30, Some(BandRepair::MinAboveMax)),
            (50, 30, 20, 1, 20, Some(BandRepair::MinAboveMax)),
            (30, 50, 20, 1, 20, Some(BandRepair::MinAboveCap)),
            (15, 15, 20, 15, 15, None),
            (15, 15, 10, 1, 10, Some(BandRepair::MinAboveCap)),
            (1, 9, 20, 1, 9, None),
            (100, 100, 20, 1, 20, Some(BandRepair::MinAboveCap)),
        ];
        for (min, max, cap, lo, hi, repair) in cases {
            let band = band_of(min, max, cap);
            assert_eq!(
                (band.lo, band.hi, band.repair),
                (lo, hi, repair),
                "{min}/{max} at a {cap} % cap"
            );
            assert!(band.lo >= 1, "a band below 1 % would be a no-op");
            assert!(band.hi <= cap, "the band broke the cap");
        }
    }

    #[test]
    fn the_band_only_reports_clipping_when_it_had_to_act() {
        assert!(!band_of(10, 25, 100).is_clipped(), "an untouched band");
        assert!(band_of(10, 25, 20).is_clipped(), "a capped band");
        assert!(band_of(50, 30, 100).is_clipped(), "a repaired band");
        assert!(!band_of(15, 15, 20).is_clipped(), "a single value is legal");
    }

    #[test]
    fn every_roll_lands_inside_the_effective_band() {
        for (min, max, cap) in [
            (10, 25, 20),
            (10, 25, 100),
            (50, 30, 100),
            (50, 30, 20),
            (30, 50, 20),
            (15, 15, 20),
            (1, 9, 20),
            (100, 100, 20),
        ] {
            let mut engine = Engine::new(0x5eed, Mode::Shock, min, max, 4, 10);
            engine.set_armed(true);
            engine.set_powered(true);
            engine.set_hard_cap(cap);
            let band = engine.effective_band();
            let mut seen_lo = i32::MAX;
            let mut seen_hi = i32::MIN;

            for _ in 0..500 {
                let start = Instant::now();
                engine.on_touch(true, start);
                let fire = fired(&engine.tick(start + PRE_SHOCK_PAUSE))
                    .unwrap_or_else(|| panic!("{min}/{max} at {cap} did not roll"));
                let intensity = i32::from(fire.intensity);
                assert!(
                    (band.lo..=band.hi).contains(&intensity),
                    "{min}/{max} at {cap} rolled {intensity}, outside {}..={}",
                    band.lo,
                    band.hi
                );
                seen_lo = seen_lo.min(intensity);
                seen_hi = seen_hi.max(intensity);
            }

            // A two-value band must actually use both ends, or the roll is
            // just a pin with extra steps.
            if band.hi > band.lo + 2 {
                assert!(
                    seen_hi - seen_lo > 1,
                    "{min}/{max} at {cap} never moved off {}",
                    seen_lo
                );
            }
        }
    }

    #[test]
    fn the_duration_ceiling_is_the_lower_of_the_radial_and_the_cap() {
        let mut engine = Engine::new(0x5eed, Mode::Shock, 1, 9, 9, 10);
        assert_eq!(engine.duration(), 9);
        assert_eq!(engine.effective_duration(), 9);

        engine.set_max_duration(3);
        assert_eq!(engine.effective_duration(), 3);
        assert!(engine.duration_clamped());

        engine.set_duration(2);
        assert_eq!(engine.effective_duration(), 2);
        assert!(!engine.duration_clamped());

        engine.set_max_duration(10);
        engine.set_duration(9);
        assert_eq!(engine.effective_duration(), 9);
    }

    #[test]
    fn the_duration_radial_and_cap_stop_at_ten_seconds() {
        let mut engine = Engine::new(0x5eed, Mode::Shock, 1, 9, 4, 10);
        engine.set_duration(15);
        assert_eq!(engine.duration(), MAX_DURATION_SECS);
        engine.set_max_duration(15);
        assert_eq!(engine.max_duration(), MAX_DURATION_SECS);
        engine.set_duration(0);
        assert_eq!(engine.duration(), 1);
    }

    #[test]
    fn every_duration_roll_stays_under_the_ceiling() {
        let mut engine = Engine::new(0x5eed, Mode::Shock, 1, 9, 9, 10);
        engine.set_armed(true);
        engine.set_powered(true);
        engine.set_max_duration(3);

        let mut seen = [false; 4];
        for _ in 0..500 {
            let start = Instant::now();
            engine.on_touch(true, start);
            let fire = fired(&engine.tick(start + PRE_SHOCK_PAUSE)).expect("no roll");
            assert!(
                (1..=3).contains(&fire.duration_secs),
                "duration {} broke the 3 s ceiling",
                fire.duration_secs
            );
            seen[usize::from(fire.duration_secs)] = true;
        }
        assert!(
            seen[1..=3].iter().all(|hit| *hit),
            "a 3 s ceiling never rolled every value"
        );
    }

    #[test]
    fn live_radials_replace_the_historical_band() {
        let mut engine = engine();
        engine.set_armed(true);
        engine.set_powered(true);
        engine.set_hard_cap(100);
        engine.set_min_roll(40);
        engine.set_max_roll(45);
        engine.set_duration(2);

        let start = Instant::now();
        engine.on_touch(true, start);
        let fire = fired(&engine.tick(start + PRE_SHOCK_PAUSE)).expect("the tick fired");
        assert!(
            (40..=45).contains(&(fire.intensity as i32)),
            "intensity {} ignored the live band",
            fire.intensity
        );
        assert!(
            (1..=2).contains(&(fire.duration_secs as i32)),
            "duration {} ignored the live duration",
            fire.duration_secs
        );
    }

    #[test]
    fn the_cooldown_bool_clears_after_the_live_cooldownset() {
        let mut engine = engine();
        engine.set_armed(true);
        engine.set_powered(true);
        engine.set_cooldown(3);

        let start = Instant::now();
        engine.on_touch(true, start);
        let _ = engine.tick(start);
        let actions = engine.tick(start + PRE_SHOCK_PAUSE);

        let clear = actions.iter().find_map(|action| match action {
            EngineAction::ClearCooldownBool(at) => Some(*at),
            _ => None,
        });
        let expected = start + PRE_SHOCK_PAUSE + Duration::from_secs(3);
        assert_eq!(clear, Some(expected), "cooldownbool did not clear on time");
        assert_eq!(engine.cooldown_secs(), 3);
    }

    #[test]
    fn the_state_is_pushed_every_ten_seconds() {
        let mut engine = engine();
        engine.set_armed(true);
        engine.set_powered(true);

        let start = Instant::now();
        engine.on_touch(true, start);
        let mut pushes = 0;
        let mut t = start;
        let end = start + Duration::from_secs(25);
        while t < end {
            let actions = engine.tick(t);
            pushes += actions
                .iter()
                .filter(|action| **action == EngineAction::PushState)
                .count();
            t += Duration::from_secs(1);
        }
        assert_eq!(
            pushes, 2,
            "expected pushes at t=10s and t=20s, got {pushes}"
        );

        // The push keeps the avatar's display fresh in idle too.
        let mut idle = Engine::new(0x5eed, Mode::Idle, 1, 9, 4, 10);
        idle.set_armed(true);
        let mut pushes = 0;
        let mut t = start;
        while t < end {
            pushes += idle
                .tick(t)
                .iter()
                .filter(|action| **action == EngineAction::PushState)
                .count();
            t += Duration::from_secs(1);
        }
        assert_eq!(pushes, 2, "idle stopped pushing the state");
    }

    #[test]
    fn disarming_cancels_a_scheduled_shock() {
        let mut engine = engine();
        engine.set_armed(true);
        engine.set_powered(true);

        let start = Instant::now();
        engine.on_touch(true, start);
        let _ = engine.tick(start);
        assert!(engine.pending_shock.is_some(), "a shock was not scheduled");

        engine.set_armed(false);
        engine.cancel_pending();
        assert!(engine.pending_shock.is_none(), "disarm left a shock armed");

        let actions = engine.tick(start + PRE_SHOCK_PAUSE + Duration::from_secs(1));
        assert!(
            !actions
                .iter()
                .any(|action| matches!(action, EngineAction::Fire(_))),
            "a cancelled shock fired anyway"
        );
        assert_eq!(engine.fires(), 0);
    }

    #[test]
    fn switching_to_idle_cancels_a_scheduled_shock() {
        let mut engine = engine();
        engine.set_armed(true);
        engine.set_powered(true);

        let start = Instant::now();
        engine.on_touch(true, start);
        assert!(engine.pending_shock.is_some());

        engine.set_mode(Mode::Idle);
        let actions = engine.tick(start + PRE_SHOCK_PAUSE);
        assert_eq!(fired(&actions), None, "a shock survived the switch to idle");
    }

    #[test]
    fn roll_face_stays_inside_the_avatar_range() {
        let mut engine = engine();
        for _ in 0..200 {
            let face = engine.roll_face();
            assert!((0..=3).contains(&face), "face {face} out of range");
        }
    }
}
