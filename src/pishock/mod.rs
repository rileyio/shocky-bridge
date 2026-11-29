//! PiShock client.
//!
//! One background thread owns a tokio runtime and speaks either the v2 broker
//! (WebSocket) or the legacy HTTP endpoint. The UI talks to it through a
//! command channel and reads events back, the same shape as the OSC link.

pub mod broker;
pub mod http;
pub mod legacy;
pub mod notice;
pub mod protocol;

use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread::{self, JoinHandle};

use tokio::sync::{mpsc, watch};

use crate::config::{Config, Transport};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op {
    Shock,
    Vibrate,
    Beep,
}

impl Op {
    pub fn label(self) -> &'static str {
        match self {
            Op::Shock => "shock",
            Op::Vibrate => "vibrate",
            Op::Beep => "beep",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Command {
    pub op: Op,
    pub intensity: u8,
    pub duration_secs: u8,
}

#[derive(Debug, Clone)]
pub struct Device {
    pub user_id: String,
    pub client_id: String,
    pub shocker_id: String,
    pub hub: String,
    pub shocker: String,
    pub paused: bool,
}

#[derive(Debug, Clone)]
pub enum Event {
    Connected {
        detail: String,
    },
    Disconnected {
        reason: String,
    },
    Sent {
        op: Op,
        intensity: u8,
        duration_secs: u8,
    },
    /// A publish response, so the UI can pair it with the command it answers.
    Ack {
        text: String,
        error: bool,
    },
    Message {
        text: String,
        error: bool,
    },
    Failed {
        reason: String,
    },
    /// The worker stopped before it ever connected. It will not retry on its
    /// own, so the UI can offer a manual reconnect instead of hammering the
    /// API.
    Unavailable {
        reason: String,
    },
}

#[derive(Debug, Clone)]
pub struct Creds {
    pub username: String,
    pub apikey: String,
    pub name: String,
    pub code: String,
}

pub struct Start {
    pub transport: Transport,
    pub creds: Creds,
    pub broker_url: String,
    pub api_auth_url: String,
    pub api_devices_url: String,
    pub api_operate_url: String,
    pub verify_url: String,
    /// Pre-resolved device. `None` means discover it over HTTP first; tests
    /// supply one to skip discovery.
    pub device: Option<Device>,
}

impl Start {
    pub fn from_config(config: &Config, transport: Transport) -> Self {
        Self {
            transport,
            creds: Creds {
                username: config.account.username.clone(),
                apikey: config.account.apikey.clone(),
                name: config.account.name.clone(),
                code: config.account.code.clone(),
            },
            broker_url: protocol::BROKER_URL.to_owned(),
            api_auth_url: protocol::AUTH_URL.to_owned(),
            api_devices_url: protocol::DEVICES_URL.to_owned(),
            api_operate_url: protocol::operate_by_share_url(&config.account.code),
            verify_url: protocol::VERIFY_URL.to_owned(),
            device: None,
        }
    }
}

pub struct Client {
    commands: mpsc::UnboundedSender<Command>,
    events: Receiver<Event>,
    shutdown: watch::Sender<bool>,
    thread: Option<JoinHandle<()>>,
}

impl Client {
    pub fn spawn(start: Start) -> std::io::Result<Self> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()?;

        let (command_tx, command_rx) = mpsc::unbounded_channel();
        let (event_tx, event_rx) = channel();
        let (shutdown_tx, shutdown_rx) = watch::channel(false);

        let thread = thread::Builder::new()
            .name("pishock".into())
            .spawn(move || {
                runtime.block_on(worker(start, command_rx, event_tx, shutdown_rx));
            })?;

        Ok(Self {
            commands: command_tx,
            events: event_rx,
            shutdown: shutdown_tx,
            thread: Some(thread),
        })
    }

    pub fn send(&self, command: Command) -> bool {
        self.commands.send(command).is_ok()
    }

    pub fn try_recv(&self) -> Option<Event> {
        self.events.try_recv().ok()
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.shutdown.send(true);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

async fn worker(
    start: Start,
    commands: mpsc::UnboundedReceiver<Command>,
    events: Sender<Event>,
    shutdown: watch::Receiver<bool>,
) {
    match start.transport {
        Transport::BrokerV2 => broker::run(start, commands, events, shutdown).await,
        Transport::LegacyHttp => legacy::run(start, commands, events, shutdown).await,
    }
}

/// Why a client could not start. "Disabled" is a configuration gap the user
/// can fix; "Failed" is an environment problem.
pub enum StartError {
    Disabled(String),
    Failed(String),
}

/// Build a client from the config.
pub fn spawn(config: &Config) -> Result<Client, StartError> {
    if config.account.username.trim().is_empty() || config.account.apikey.trim().is_empty() {
        return Err(StartError::Disabled(
            "no username or API key (press 2, enter on the field)".to_owned(),
        ));
    }
    if config.pishock.transport == Transport::LegacyHttp && config.account.code.trim().is_empty() {
        return Err(StartError::Disabled(
            "legacy transport needs a share code".to_owned(),
        ));
    }
    Client::spawn(Start::from_config(config, config.pishock.transport))
        .map_err(|err| StartError::Failed(format!("worker: {err}")))
}

pub(crate) fn emit(events: &Sender<Event>, event: Event) {
    let _ = events.send(event);
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::{SinkExt, StreamExt};
    use std::time::{Duration, Instant};
    use tokio_tungstenite::tungstenite::Message;

    fn local_device() -> Device {
        Device {
            user_id: "123".into(),
            client_id: "6969".into(),
            shocker_id: "321".into(),
            hub: "local".into(),
            shocker: "shocker".into(),
            paused: false,
        }
    }

    #[test]
    fn publishes_over_a_local_broker() {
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
                    r#"{"ErrorCode":null,"IsError":false,"Message":"Publish successful.","OriginalCommand":"x"}"#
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
            device: Some(local_device()),
        };

        let client = Client::spawn(start).unwrap();

        let deadline = Instant::now() + Duration::from_secs(5);
        let mut connected = false;
        while Instant::now() < deadline && !connected {
            if matches!(client.try_recv(), Some(Event::Connected { .. })) {
                connected = true;
            }
            thread::sleep(Duration::from_millis(10));
        }
        assert!(connected, "client never connected");

        assert!(client.send(Command {
            op: Op::Vibrate,
            intensity: 1,
            duration_secs: 1,
        }));

        let deadline = Instant::now() + Duration::from_secs(5);
        let mut sent = false;
        let mut replied = false;
        while Instant::now() < deadline && !(sent && replied) {
            match client.try_recv() {
                Some(Event::Sent { op, .. }) => {
                    assert_eq!(op, Op::Vibrate);
                    sent = true;
                }
                Some(Event::Message { text, error }) => {
                    if text.contains("Publish successful") {
                        assert!(!error);
                        replied = true;
                    }
                }
                _ => thread::sleep(Duration::from_millis(10)),
            }
        }
        assert!(sent, "no Sent event");
        assert!(replied, "no broker reply");

        drop(client);
        let seen = runtime.block_on(server).unwrap();
        assert!(
            seen.iter()
                .any(|text| text.contains("PUBLISH") && text.contains("\"m\":\"v\"")),
            "publish never reached the broker: {seen:?}"
        );
        assert!(
            seen.iter().any(|text| text.contains("SUBSCRIBE")),
            "never subscribed: {seen:?}"
        );
    }
}
