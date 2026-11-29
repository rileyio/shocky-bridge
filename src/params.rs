//! The parameter contract exposed by the Shocky collar.
//!
//! `describe` turns a raw value into the short gloss the status table shows in
//! brackets, so `funtype = 0` reads as `0 (Shock Mode)`.
//!
//! This is the whole interface between the avatar and this program. The
//! directions and the scaling notes live here rather than in the engine
//! because the avatar's menu is what defines them.

/// VRChat parameter types.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Bool,
    Int,
    Float,
}

impl Kind {
    pub fn label(self) -> &'static str {
        match self {
            Kind::Bool => "bool",
            Kind::Int => "int",
            Kind::Float => "float",
        }
    }
}

/// Who writes the parameter. `Both` means the menu and this program both do,
/// which is the case for everything the avatar mirrors back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dir {
    ToAvatar,
    FromAvatar,
    Both,
}

impl Dir {
    pub fn arrow(self) -> &'static str {
        match self {
            Dir::ToAvatar => "app > avatar",
            Dir::FromAvatar => "avatar > app",
            Dir::Both => "both",
        }
    }
}

pub struct ParamSpec {
    /// Name without the configured prefix.
    pub name: &'static str,
    pub kind: Kind,
    pub dir: Dir,
    /// Short operator note, including the radial scale where one applies.
    pub note: &'static str,
}

/// Every parameter the collar understands, in the order the UI lists them.
pub const PARAMS: &[ParamSpec] = &[
    ParamSpec {
        name: "onoroff",
        kind: Kind::Bool,
        dir: Dir::Both,
        note: "Power / GAMEON mirror: false puts the collar to sleep",
    },
    ParamSpec {
        name: "TouchPoint_0",
        kind: Kind::Bool,
        dir: Dir::FromAvatar,
        note: "contact pulse, one frame",
    },
    ParamSpec {
        name: "funtype",
        kind: Kind::Int,
        dir: Dir::Both,
        note: "0 shock, 1 vibrate, 2 idle",
    },
    ParamSpec {
        name: "minroll",
        kind: Kind::Float,
        dir: Dir::Both,
        note: "percent / 100",
    },
    ParamSpec {
        name: "maxroll",
        kind: Kind::Float,
        dir: Dir::Both,
        note: "percent / 100",
    },
    ParamSpec {
        name: "duration",
        kind: Kind::Float,
        dir: Dir::Both,
        note: "seconds / 10",
    },
    ParamSpec {
        name: "cooldownset",
        kind: Kind::Float,
        dir: Dir::Both,
        note: "seconds / 100",
    },
    ParamSpec {
        name: "randomnum",
        kind: Kind::Float,
        dir: Dir::ToAvatar,
        note: "rolled intensity / 100, drives the display",
    },
    ParamSpec {
        name: "cooldownbool",
        kind: Kind::Bool,
        dir: Dir::Both,
        note: "held true while cooling down",
    },
    ParamSpec {
        name: "codeon",
        kind: Kind::Bool,
        dir: Dir::ToAvatar,
        note: "companion alive; gates every reaction",
    },
    ParamSpec {
        name: "randomint",
        kind: Kind::Int,
        dir: Dir::ToAvatar,
        note: "idle face, 0..3",
    },
];

pub fn find(name: &str) -> Option<&'static ParamSpec> {
    PARAMS.iter().find(|p| p.name == name)
}

/// A short, human gloss for a value, or `None` when the raw value speaks for
/// itself.
pub fn describe(name: &str, value: &crate::osc::Arg) -> Option<String> {
    use crate::osc::Arg;

    match (name, value) {
        ("onoroff", Arg::Bool(on)) => Some(if *on { "active" } else { "asleep" }.to_owned()),
        ("funtype", Arg::Int(mode)) => Some(
            match mode {
                0 => "Shock Mode",
                1 => "Vibrate Mode",
                2 => "Idle",
                _ => "unknown mode",
            }
            .to_owned(),
        ),
        ("codeon", Arg::Bool(on)) => {
            Some(if *on { "app connected" } else { "app offline" }.to_owned())
        }
        ("cooldownbool", Arg::Bool(active)) => {
            Some(if *active { "cooling down" } else { "ready" }.to_owned())
        }
        ("TouchPoint_0", Arg::Bool(true)) => Some("contact".to_owned()),
        ("minroll" | "maxroll", Arg::Float(radial)) => {
            Some(format!("{:.0} %", (radial * 100.0).round()))
        }
        ("duration", Arg::Float(radial)) => Some(format!(
            "{:.0} s",
            (radial * 10.0)
                .round()
                .clamp(1.0, crate::config::MAX_DURATION_SECS as f32)
        )),
        ("cooldownset", Arg::Float(radial)) => {
            Some(format!("{:.0} s", (radial * 100.0).round().max(0.0)))
        }
        ("randomnum", Arg::Float(radial)) => {
            Some(format!("{:.0} % intensity", (radial * 100.0).round()))
        }
        ("randomint", Arg::Int(face)) => Some(format!("idle face {face}")),
        _ => None,
    }
}

/// Full VRChat address for a parameter, e.g.
/// `/avatar/parameters/pishock/onoroff`.
pub fn address(prefix: &str, name: &str) -> String {
    format!("/avatar/parameters/{prefix}{name}")
}

/// Inverse of [`address`]: returns the parameter name when `address` belongs to
/// this collar. The returned slice borrows only `address`, so callers can keep
/// mutating the prefix's owner.
pub fn name_from_address<'a>(prefix: &str, address: &'a str) -> Option<&'a str> {
    let full = format!("/avatar/parameters/{prefix}");
    address.strip_prefix(&full)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_and_strips_addresses_with_a_nested_prefix() {
        let addr = address("pishock/", "onoroff");
        assert_eq!(addr, "/avatar/parameters/pishock/onoroff");
        assert_eq!(name_from_address("pishock/", &addr), Some("onoroff"));
        assert_eq!(
            name_from_address("pishock/", "/avatar/parameters/other"),
            None
        );
    }

    #[test]
    fn values_get_a_short_gloss() {
        use crate::osc::Arg;

        assert_eq!(
            describe("onoroff", &Arg::Bool(true)).as_deref(),
            Some("active")
        );
        assert_eq!(
            describe("onoroff", &Arg::Bool(false)).as_deref(),
            Some("asleep")
        );
        assert_eq!(
            describe("funtype", &Arg::Int(0)).as_deref(),
            Some("Shock Mode")
        );
        assert_eq!(
            describe("funtype", &Arg::Int(1)).as_deref(),
            Some("Vibrate Mode")
        );
        assert_eq!(describe("funtype", &Arg::Int(2)).as_deref(), Some("Idle"));
        assert_eq!(
            describe("maxroll", &Arg::Float(0.09)).as_deref(),
            Some("9 %")
        );
        assert_eq!(
            describe("duration", &Arg::Float(0.4)).as_deref(),
            Some("4 s")
        );
        assert_eq!(
            describe("cooldownset", &Arg::Float(0.1)).as_deref(),
            Some("10 s")
        );
        assert_eq!(
            describe("randomnum", &Arg::Float(0.07)).as_deref(),
            Some("7 % intensity")
        );
        assert_eq!(
            describe("cooldownbool", &Arg::Bool(true)).as_deref(),
            Some("cooling down")
        );
        assert_eq!(
            describe("randomint", &Arg::Int(2)).as_deref(),
            Some("idle face 2")
        );
        assert_eq!(describe("TouchPoint_0", &Arg::Bool(false)), None);
    }

    #[test]
    fn every_documented_parameter_is_known() {
        for name in [
            "onoroff",
            "TouchPoint_0",
            "funtype",
            "minroll",
            "maxroll",
            "duration",
            "cooldownset",
            "randomnum",
            "cooldownbool",
            "codeon",
            "randomint",
        ] {
            assert!(find(name).is_some(), "{name} missing from PARAMS");
        }
        assert_eq!(PARAMS.len(), 11);
    }
}
