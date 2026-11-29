//! Legacy HTTP fallback: one operate request per command, authenticated
//! with the share code. No connection, no device discovery. The endpoint is
//! `ps.pishock.com/pishock/operate` — `do.pishock.com` was retired by PiShock
//! in March 2026 and 404s everything.

use std::sync::mpsc::Sender;
use std::time::Duration;

use tokio::sync::mpsc::UnboundedReceiver;
use tokio::sync::watch;

use crate::pishock::{Event, Start, emit, protocol};

enum Verification {
    Verified,
    /// The check itself could not answer; carry on rather than block.
    Unknown(String),
    Rejected(String),
}

async fn verify(client: &reqwest::Client, start: &Start) -> Verification {
    let response = client
        .post(&start.verify_url)
        .json(&protocol::verify_body(
            &start.creds.username,
            &start.creds.apikey,
        ))
        .send()
        .await;

    let response = match response {
        Ok(response) => response,
        Err(err) => return Verification::Rejected(format!("could not reach PiShock: {err}")),
    };

    match response.status().as_u16() {
        200..=299 => Verification::Verified,
        401 | 403 => Verification::Rejected(
            "credentials rejected: check the username and API key".to_owned(),
        ),
        other => Verification::Unknown(format!("credential check returned {other}")),
    }
}

pub async fn run(
    start: Start,
    mut commands: UnboundedReceiver<crate::pishock::Command>,
    events: Sender<Event>,
    mut shutdown: watch::Receiver<bool>,
) {
    let client = match reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .build()
    {
        Ok(client) => client,
        Err(err) => {
            emit(
                &events,
                Event::Failed {
                    reason: format!("http client: {err}"),
                },
            );
            return;
        }
    };

    match verify(&client, &start).await {
        Verification::Verified => emit(
            &events,
            Event::Connected {
                detail: format!(
                    "legacy http · credentials ok · code {}",
                    tail(&start.creds.code)
                ),
            },
        ),
        Verification::Unknown(warning) => {
            emit(
                &events,
                Event::Message {
                    text: format!("{warning} — continuing anyway"),
                    error: false,
                },
            );
            emit(
                &events,
                Event::Connected {
                    detail: format!("legacy http · code {}", tail(&start.creds.code)),
                },
            );
        }
        Verification::Rejected(reason) => {
            emit(&events, Event::Unavailable { reason });
            return;
        }
    }

    loop {
        tokio::select! {
            _ = shutdown.changed() => return,
            command = commands.recv() => {
                let Some(command) = command else {
                    return;
                };

                let body = protocol::operate_body(&start.creds.name, &command);

                // The v1 API requires both headers: the API key and the
                // username (X-PiShock-UserId carries the username, not the
                // numeric id — confirmed against the python-pishock v3 PR).
                match client
                    .post(&start.api_operate_url)
                    .header("X-PiShock-Api-Key", &start.creds.apikey)
                    .header("X-PiShock-UserId", &start.creds.username)
                    .json(&body)
                    .send()
                    .await
                {
                    Ok(response) => {
                        let status = response.status();
                        let text = response.text().await.unwrap_or_default();
                        // Sent first so the UI can pair the acknowledgement
                        // with the command that produced it.
                        emit(
                            &events,
                            Event::Sent {
                                op: command.op,
                                intensity: command.intensity,
                                duration_secs: command.duration_secs,
                            },
                        );
                        if status.is_success() {
                            emit(
                                &events,
                                Event::Ack {
                                    text: text.trim().to_owned(),
                                    error: false,
                                },
                            );
                        } else {
                            emit(
                                &events,
                                Event::Ack {
                                    text: format!("{status}: {}", text.trim()),
                                    error: true,
                                },
                            );
                        }
                    }
                    Err(err) => emit(
                        &events,
                        Event::Failed {
                            reason: format!("request: {err}"),
                        },
                    ),
                }
            }
        }
    }
}

fn tail(code: &str) -> String {
    if code.len() <= 4 {
        return code.to_owned();
    }
    format!("…{}", &code[code.len() - 4..])
}
