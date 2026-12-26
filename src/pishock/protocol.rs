//! PiShock protocol shapes.
//!
//! Pure functions only: this is where the exact wire format lives, so it can be
//! tested without a socket. Everything here follows the v1 API spec.

use serde_json::{Value, json};

use crate::pishock::{Command, Op};

/// The v1 API host (swagger at `/swagger/v1/swagger.json`). `do.pishock.com`
/// was retired by PiShock (announced 2026-03-20) and 404s everything;
/// `ps.pishock.com/pishock/operate` now 401s the old body-credentials shape.
pub const API_BASE: &str = "https://api.pishock.com";
/// Read-only, so it can check the API key without operating anything: 200 for
/// a good key, 401 for a bad one. It ignores the username header, and the body
/// holds the account's email addresses, so only the status is ever used.
pub const ACCOUNT_URL: &str = "https://api.pishock.com/Account";

/// `POST {API_BASE}/Shockers/OperateByShare/{code}`. The share code — not the
/// owned shocker id — is deliberate: its owner-set caps (max intensity and
/// duration, allowed modes) stay in force, which `OperateById` would bypass.
pub fn operate_by_share_url(share_code: &str) -> String {
    format!(
        "{API_BASE}/Shockers/OperateByShare/{}",
        encode_segment(share_code)
    )
}

/// The v1 operate body (`OperateShockerRequest` in the swagger spec).
/// `Operation` is 0 shock, 1 vibrate, 2 beep; duration is milliseconds,
/// intensity a percentage when `IntensityAsPercentage` is set — which it is,
/// because the share code's owner-set caps are expressed in percent.
pub fn operate_body(origin: &str, command: &Command) -> Value {
    json!({
        "AgentName": origin,
        "Operation": command.op.code(),
        "Duration": u32::from(command.duration_secs) * 1000,
        "Intensity": command.intensity,
        "IntensityAsPercentage": true,
    })
}

/// Percent-encode one path segment, so an odd share code cannot change the
/// address a command goes to.
fn encode_segment(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

impl Op {
    pub fn code(self) -> u8 {
        match self {
            Op::Shock => 0,
            Op::Vibrate => 1,
            Op::Beep => 2,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn command(op: Op, intensity: u8, duration_secs: u8) -> Command {
        Command {
            op,
            intensity,
            duration_secs,
        }
    }

    #[test]
    fn the_operate_body_matches_the_v1_spec() {
        let value = operate_body("VRCOSCSHOCK", &command(Op::Shock, 7, 4));
        assert_eq!(value["AgentName"], "VRCOSCSHOCK");
        assert_eq!(value["Operation"], 0);
        assert_eq!(value["Intensity"], 7);
        assert_eq!(value["IntensityAsPercentage"], true);
        // Duration is milliseconds in the v1 API.
        assert_eq!(value["Duration"], 4000);

        let vibrate = operate_body("VRCOSCSHOCK", &command(Op::Vibrate, 3, 2));
        assert_eq!(vibrate["Operation"], 1);
        assert_eq!(vibrate["Duration"], 2000);
    }

    #[test]
    fn the_operate_url_carries_the_share_code() {
        assert_eq!(
            operate_by_share_url("17519CD8GAP"),
            "https://api.pishock.com/Shockers/OperateByShare/17519CD8GAP"
        );
        // A code with odd characters must not break out of the path segment.
        assert_eq!(
            operate_by_share_url("a b/c"),
            "https://api.pishock.com/Shockers/OperateByShare/a%20b%2Fc"
        );
    }

    #[test]
    fn operation_codes_agree_with_the_docs() {
        assert_eq!(Op::Shock.code(), 0);
        assert_eq!(Op::Vibrate.code(), 1);
        assert_eq!(Op::Beep.code(), 2);
    }

    #[test]
    fn encoding_leaves_plain_values_alone_and_escapes_spaces() {
        assert_eq!(encode_segment("5c67-8926"), "5c67-8926");
        assert_eq!(encode_segment("a b"), "a%20b");
        assert_eq!(encode_segment("puppy+73"), "puppy%2B73");
    }

    #[test]
    fn the_operate_endpoint_is_the_live_api_host() {
        // `do.pishock.com` was retired (2026-03) and 404s everything; the
        // commands go through the v1 API on api.pishock.com now.
        assert!(API_BASE.starts_with("https://api.pishock.com"));
        assert!(!API_BASE.contains("do.pishock.com"));
        assert_eq!(ACCOUNT_URL, format!("{API_BASE}/Account"));
    }
}
