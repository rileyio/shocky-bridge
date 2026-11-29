//! Account and device discovery. Two GETs, then the broker knows where to
//! publish.

use std::time::Duration;

use reqwest::Client;

use crate::pishock::protocol;
use crate::pishock::{Device, Start};

pub async fn discover(start: &Start) -> Result<Device, String> {
    let client = Client::builder()
        .timeout(Duration::from_secs(10))
        .build()
        .map_err(|err| format!("http client: {err}"))?;

    let auth = client
        .get(&start.api_auth_url)
        .query(&[
            ("apikey", start.creds.apikey.as_str()),
            ("username", start.creds.username.as_str()),
        ])
        .send()
        .await
        .map_err(|err| format!("auth request: {err}"))?;
    let status = auth.status();
    let body = auth.text().await.unwrap_or_default();
    if !status.is_success() {
        return Err(http_error("auth", status, &body));
    }
    let user_id =
        protocol::parse_user_id(&body).map_err(|err| format!("{err}: {}", snippet(&body)))?;

    let devices = client
        .get(&start.api_devices_url)
        .query(&[
            ("UserId", user_id.as_str()),
            ("Token", start.creds.apikey.as_str()),
            ("api", "true"),
        ])
        .send()
        .await
        .map_err(|err| format!("devices request: {err}"))?;
    let status = devices.status();
    let body = devices.text().await.unwrap_or_default();
    if !status.is_success() {
        return Err(http_error("devices", status, &body));
    }

    protocol::parse_device(&body, &user_id)
}

fn http_error(what: &str, status: reqwest::StatusCode, body: &str) -> String {
    let detail = snippet(body);
    if detail.is_empty() {
        format!("{what} returned {status}")
    } else {
        format!("{what} returned {status}: {detail}")
    }
}

fn snippet(body: &str) -> String {
    let trimmed = body.trim();
    let mut out: String = trimmed.chars().take(160).collect();
    if trimmed.chars().count() > 160 {
        out.push('…');
    }
    out
}
