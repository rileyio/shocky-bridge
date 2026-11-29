//! PiShock protocol shapes.
//!
//! Pure functions only: this is where the exact wire format lives, so it can be
//! tested without a socket. Everything here follows the v2 broker
//! documentation, and the legacy `apioperate` shape for the fallback.

use serde::Deserialize;
use serde_json::{Value, json};

use crate::pishock::{Command, Device, Op};

pub const BROKER_URL: &str = "wss://broker.pishock.com/v2";
pub const AUTH_URL: &str = "https://auth.pishock.com/Auth/GetUserIfAPIKeyValid";
pub const DEVICES_URL: &str = "https://ps.pishock.com/PiShock/GetUserDevices";
/// The v1 API host (swagger at `/swagger/v1/swagger.json`). `do.pishock.com`
/// was retired by PiShock (announced 2026-03-20) and 404s everything;
/// `ps.pishock.com/pishock/operate` now 401s the old body-credentials shape.
pub const API_BASE: &str = "https://api.pishock.com";
/// Both old verify hosts are dead (`do.pishock.com` retired, `auth.pishock.com`
/// 404s every path). The check is best-effort: a failure is reported as
/// "unknown" and the run continues.
pub const VERIFY_URL: &str = "https://do.pishock.com/api/VerifyApiCredentials";

/// `POST {API_BASE}/Shockers/OperateByShare/{code}`. The share code — not the
/// owned shocker id — is deliberate: its owner-set caps (max intensity and
/// duration, allowed modes) stay in force, which `OperateById` would bypass.
pub fn operate_by_share_url(share_code: &str) -> String {
    format!(
        "{API_BASE}/Shockers/OperateByShare/{}",
        encode_query(share_code)
    )
}

/// Credential check used before the first command. The API answers 200 for a
/// valid pair and 403 for a bad one.
pub fn verify_body(username: &str, apikey: &str) -> Value {
    json!({ "Username": username, "Apikey": apikey })
}

pub fn ping() -> String {
    json!({ "Operation": "PING" }).to_string()
}

pub fn subscribe(client_id: &str) -> String {
    json!({
        "Operation": "SUBSCRIBE",
        "Targets": [format!("{client_id}-ping"), format!("{client_id}-log")],
    })
    .to_string()
}

pub fn publish(device: &Device, origin: &str, command: &Command) -> String {
    json!({
        "Operation": "PUBLISH",
        "PublishCommands": [{
            "Target": format!("c{}-ops", device.client_id),
            "Body": {
                "id": device.shocker_id,
                "m": command.op.mode(),
                // Both are strings in the documented payload.
                "i": command.intensity.to_string(),
                "d": (u32::from(command.duration_secs) * 1000).to_string(),
                "r": true,
                "l": {
                    "u": device.user_id,
                    "ty": "api",
                    "w": false,
                    "h": false,
                    "o": origin,
                },
            },
        }],
    })
    .to_string()
}

/// The v1 operate body (`OperateShockerRequest` in the swagger spec).
/// `Operation` is 0 shock, 1 vibrate, 2 beep; duration is milliseconds,
/// intensity a percentage when `IntensityAsPercentage` is set — which it is,
/// because the share code's owner-set caps are expressed in percent.
pub fn operate_body(origin: &str, command: &Command) -> Value {
    json!({
        "AgentName": origin,
        "Operation": command.op.legacy_code(),
        "Duration": u32::from(command.duration_secs) * 1000,
        "Intensity": command.intensity,
        "IntensityAsPercentage": true,
    })
}

#[derive(Debug, Clone, Deserialize)]
pub struct Response {
    #[serde(rename = "ErrorCode", default)]
    pub error_code: Option<Value>,
    #[serde(rename = "IsError", default)]
    pub is_error: bool,
    #[serde(rename = "Message", default)]
    pub message: String,
    #[serde(rename = "OriginalCommand", default)]
    pub original_command: Option<String>,
}

pub fn parse_response(text: &str) -> Option<Response> {
    serde_json::from_str(text).ok()
}

/// The auth endpoint returns more than we need; the only field that matters is
/// `UserID`. Its casing has varied, so match case-insensitively and accept a
/// number or a string.
pub fn parse_user_id(body: &str) -> Result<String, String> {
    let value: Value =
        serde_json::from_str(body).map_err(|err| format!("auth response was not JSON: {err}"))?;
    let object = value
        .as_object()
        .ok_or_else(|| "auth response was not an object".to_owned())?;

    for (key, value) in object {
        if key.eq_ignore_ascii_case("userid") {
            return id_from_value(value)
                .ok_or_else(|| "UserID was neither a number nor a string".to_owned());
        }
    }

    Err("auth response did not contain UserID".to_owned())
}

#[derive(Debug, Deserialize)]
struct RawHub {
    #[serde(rename = "clientId")]
    client_id: Value,
    #[serde(default)]
    name: String,
    #[serde(default)]
    shockers: Vec<RawShocker>,
}

#[derive(Debug, Deserialize)]
struct RawShocker {
    #[serde(rename = "shockerId")]
    shocker_id: Value,
    #[serde(default)]
    name: String,
    #[serde(default, rename = "isPaused")]
    is_paused: bool,
}

/// `GetUserDevices` returns hubs, each with shockers. Take the first usable
/// pair; a second device can be selectable later.
pub fn parse_device(body: &str, user_id: &str) -> Result<Device, String> {
    let hubs: Vec<RawHub> =
        serde_json::from_str(body).map_err(|err| format!("devices response: {err}"))?;

    for hub in hubs {
        let client_id = match id_from_value(&hub.client_id) {
            Some(id) => id,
            None => continue,
        };
        for shocker in hub.shockers {
            let Some(shocker_id) = id_from_value(&shocker.shocker_id) else {
                continue;
            };
            let hub_name = if hub.name.is_empty() {
                format!("hub {client_id}")
            } else {
                hub.name
            };
            let shocker_name = if shocker.name.is_empty() {
                format!("shocker {shocker_id}")
            } else {
                shocker.name
            };
            return Ok(Device {
                user_id: user_id.to_owned(),
                client_id,
                shocker_id,
                hub: hub_name,
                shocker: shocker_name,
                paused: shocker.is_paused,
            });
        }
    }

    Err("no shocker found on this account".to_owned())
}

fn id_from_value(value: &Value) -> Option<String> {
    match value {
        Value::Number(number) => Some(number.to_string()),
        Value::String(text) if !text.is_empty() => Some(text.clone()),
        _ => None,
    }
}

/// Percent-encode a query value. The API's credentials are normally plain
/// ASCII, but a username with a space should not break the connect URL.
pub fn encode_query(value: &str) -> String {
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
    pub fn mode(self) -> &'static str {
        match self {
            Op::Shock => "s",
            Op::Vibrate => "v",
            Op::Beep => "b",
        }
    }

    pub fn legacy_code(self) -> u8 {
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

    fn device() -> Device {
        Device {
            user_id: "123".into(),
            client_id: "6969".into(),
            shocker_id: "321".into(),
            hub: "PiShock 1".into(),
            shocker: "Shocker 1".into(),
            paused: false,
        }
    }

    fn command(op: Op, intensity: u8, duration_secs: u8) -> Command {
        Command {
            op,
            intensity,
            duration_secs,
        }
    }

    #[test]
    fn the_credential_check_sends_username_and_key() {
        let body = verify_body("puppy73", "5c67");
        assert_eq!(body["Username"], "puppy73");
        assert_eq!(body["Apikey"], "5c67");
        assert_eq!(body.as_object().map(|object| object.len()), Some(2));
    }

    #[test]
    fn publish_matches_the_documented_shape() {
        let text = publish(&device(), "VRCOSCSHOCK", &command(Op::Shock, 7, 4));
        let value: Value = serde_json::from_str(&text).unwrap();

        assert_eq!(value["Operation"], "PUBLISH");
        let body = &value["PublishCommands"][0];
        assert_eq!(body["Target"], "c6969-ops");
        assert_eq!(body["Body"]["id"], "321");
        assert_eq!(body["Body"]["m"], "s");
        assert_eq!(body["Body"]["i"], "7");
        assert_eq!(body["Body"]["d"], "4000");
        assert_eq!(body["Body"]["r"], true);
        assert_eq!(body["Body"]["l"]["u"], "123");
        assert_eq!(body["Body"]["l"]["ty"], "api");
        assert_eq!(body["Body"]["l"]["w"], false);
        assert_eq!(body["Body"]["l"]["h"], false);
        assert_eq!(body["Body"]["l"]["o"], "VRCOSCSHOCK");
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
    fn modes_and_legacy_codes_agree_with_the_docs() {
        assert_eq!(Op::Shock.mode(), "s");
        assert_eq!(Op::Vibrate.mode(), "v");
        assert_eq!(Op::Beep.mode(), "b");
        assert_eq!(Op::Shock.legacy_code(), 0);
        assert_eq!(Op::Vibrate.legacy_code(), 1);
        assert_eq!(Op::Beep.legacy_code(), 2);
    }

    #[test]
    fn duration_is_converted_to_milliseconds() {
        let text = publish(&device(), "x", &command(Op::Beep, 1, 15));
        let value: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(value["PublishCommands"][0]["Body"]["d"], "15000");
    }

    #[test]
    fn subscribe_uses_the_documented_targets() {
        let value: Value = serde_json::from_str(&subscribe("6969")).unwrap();
        assert_eq!(value["Operation"], "SUBSCRIBE");
        assert_eq!(value["Targets"][0], "6969-ping");
        assert_eq!(value["Targets"][1], "6969-log");
    }

    #[test]
    fn responses_parse_including_errors() {
        let ok = parse_response(
            r#"{"ErrorCode":null,"IsError":false,"Message":"Publish successful.","OriginalCommand":"x"}"#,
        )
        .unwrap();
        assert!(!ok.is_error);
        assert_eq!(ok.message, "Publish successful.");
        assert_eq!(ok.original_command.as_deref(), Some("x"));

        let bad = parse_response(
            r#"{"ErrorCode":401,"IsError":true,"Message":"Not Authorized.","OriginalCommand":null}"#,
        )
        .unwrap();
        assert!(bad.is_error);
        assert_eq!(bad.message, "Not Authorized.");
    }

    #[test]
    fn user_id_is_found_regardless_of_casing() {
        assert_eq!(parse_user_id(r#"{"UserID":123}"#).unwrap(), "123");
        assert_eq!(parse_user_id(r#"{"userId":"456"}"#).unwrap(), "456");
        assert!(parse_user_id(r#"{"other":1}"#).is_err());
        assert!(parse_user_id("not json").is_err());
    }

    #[test]
    fn devices_pick_the_first_shocker() {
        let body = r#"[
            {"clientId":6969,"name":"PiShock 1","userId":123,"username":"u",
             "shockers":[{"name":"Shocker 1","shockerId":321,"isPaused":false}]},
            {"clientId":420,"name":"PiShock 2","shockers":[{"name":"S2","shockerId":456}]}
        ]"#;
        let device = parse_device(body, "123").unwrap();
        assert_eq!(device.client_id, "6969");
        assert_eq!(device.shocker_id, "321");
        assert_eq!(device.hub, "PiShock 1");
        assert_eq!(device.shocker, "Shocker 1");
        assert!(!device.paused);
    }

    #[test]
    fn devices_reject_an_account_with_none() {
        assert!(parse_device("[]", "1").is_err());
        assert!(parse_device(r#"[{"clientId":1,"shockers":[]}]"#, "1").is_err());
    }

    #[test]
    fn query_encoding_leaves_credentials_alone_and_escapes_spaces() {
        assert_eq!(encode_query("5c67-8926"), "5c67-8926");
        assert_eq!(encode_query("a b"), "a%20b");
        assert_eq!(encode_query("puppy+73"), "puppy%2B73");
    }

    #[test]
    fn the_operate_endpoint_is_the_live_api_host() {
        // `do.pishock.com` was retired (2026-03) and 404s everything; the
        // commands go through the v1 API on api.pishock.com now.
        assert!(API_BASE.starts_with("https://api.pishock.com"));
        assert!(!API_BASE.contains("do.pishock.com"));
    }
}
