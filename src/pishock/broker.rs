//! The v2 broker: connect, subscribe to the device channels, publish commands,
//! and reconnect with backoff.

use std::sync::mpsc::Sender;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use tokio::sync::mpsc::UnboundedReceiver;
use tokio::sync::watch;
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message;

use crate::pishock::{Command, Device, Event, Start, emit, protocol};

pub async fn run(
    start: Start,
    mut commands: UnboundedReceiver<Command>,
    events: Sender<Event>,
    mut shutdown: watch::Receiver<bool>,
) {
    let mut backoff = Duration::from_secs(2);
    let mut device = start.device.clone();
    let mut ever_connected = false;

    loop {
        if *shutdown.borrow() {
            return;
        }

        if device.is_none() {
            match crate::pishock::http::discover(&start).await {
                Ok(found) => device = Some(found),
                // Never retry discovery on our own: the user gets a banner and
                // a hotkey. This keeps a wrong key from hammering the API.
                Err(reason) => {
                    let reason = if reason.contains("404") {
                        format!(
                            "{reason} — the broker's auth endpoint is gone; set transport to \
                             legacy_http in Settings and press R"
                        )
                    } else {
                        reason
                    };
                    emit(&events, Event::Unavailable { reason });
                    return;
                }
            }
        }

        let Some(current) = device.clone() else {
            continue;
        };

        match session(
            &start,
            &current,
            &mut commands,
            &events,
            &mut shutdown,
            &mut ever_connected,
        )
        .await
        {
            Ok(()) => backoff = Duration::from_secs(2),
            Err(reason) => {
                if !ever_connected {
                    // Same rule for a failed first handshake.
                    emit(&events, Event::Unavailable { reason });
                    return;
                }
                emit(&events, Event::Disconnected { reason });
            }
        }

        if *shutdown.borrow() {
            return;
        }
        if sleep_or_stop(backoff, &mut shutdown).await {
            return;
        }
        backoff = (backoff * 2).min(Duration::from_secs(30));
    }
}

async fn session(
    start: &Start,
    device: &Device,
    commands: &mut UnboundedReceiver<Command>,
    events: &Sender<Event>,
    shutdown: &mut watch::Receiver<bool>,
    ever_connected: &mut bool,
) -> Result<(), String> {
    let url = format!(
        "{}?Username={}&ApiKey={}",
        start.broker_url,
        protocol::encode_query(&start.creds.username),
        protocol::encode_query(&start.creds.apikey),
    );

    let (socket, _response) = connect_async(&url)
        .await
        .map_err(|err| format!("connect: {err}"))?;
    let (mut sink, mut stream) = socket.split();

    sink.send(Message::text(protocol::subscribe(&device.client_id)))
        .await
        .map_err(|err| format!("subscribe: {err}"))?;

    let detail = if device.paused {
        format!("{} / {} (paused)", device.hub, device.shocker)
    } else {
        format!("{} / {}", device.hub, device.shocker)
    };
    emit(events, Event::Connected { detail });
    *ever_connected = true;

    let mut heartbeat = tokio::time::interval(Duration::from_secs(30));
    heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    heartbeat.tick().await; // the first tick is immediate

    loop {
        tokio::select! {
            changed = shutdown.changed() => {
                // Either asked to stop or the handle was dropped.
                let _ = changed;
                return Ok(());
            }
            _ = heartbeat.tick() => {
                sink.send(Message::text(protocol::ping()))
                    .await
                    .map_err(|err| format!("heartbeat: {err}"))?;
            }
            command = commands.recv() => {
                let Some(command) = command else {
                    return Ok(());
                };
                let text = protocol::publish(device, &start.creds.name, &command);
                sink.send(Message::text(text))
                    .await
                    .map_err(|err| format!("publish: {err}"))?;
                emit(events, Event::Sent {
                    op: command.op,
                    intensity: command.intensity,
                    duration_secs: command.duration_secs,
                });
            }
            message = stream.next() => {
                match message {
                    Some(Ok(Message::Text(text))) => {
                        handle_text(events, text.as_str());
                    }
                    Some(Ok(Message::Ping(payload))) => {
                        sink.send(Message::Pong(payload))
                            .await
                            .map_err(|err| format!("pong: {err}"))?;
                    }
                    Some(Ok(Message::Close(_))) | None => return Ok(()),
                    Some(Err(err)) => return Err(format!("socket: {err}")),
                    _ => {}
                }
            }
        }
    }
}

fn handle_text(events: &Sender<Event>, text: &str) {
    let Some(response) = protocol::parse_response(text) else {
        emit(
            events,
            Event::Message {
                text: text.to_owned(),
                error: false,
            },
        );
        return;
    };

    let message = match (&response.error_code, response.is_error) {
        (Some(code), true) => format!("{} (code {code})", response.message),
        _ => response.message,
    };

    let is_publish = response
        .original_command
        .as_deref()
        .is_some_and(|command| command.contains("PUBLISH"));

    let event = if is_publish {
        Event::Ack {
            text: message,
            error: response.is_error,
        }
    } else {
        Event::Message {
            text: message,
            error: response.is_error,
        }
    };
    emit(events, event);
}

/// Sleep, waking early if asked to stop. Returns true when stopping.
async fn sleep_or_stop(duration: Duration, shutdown: &mut watch::Receiver<bool>) -> bool {
    tokio::select! {
        _ = tokio::time::sleep(duration) => false,
        _ = shutdown.changed() => true,
    }
}
