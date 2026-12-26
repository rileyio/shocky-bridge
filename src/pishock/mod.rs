//! PiShock client.
//!
//! One background thread owns a tokio runtime and speaks to the v1
//! HTTP API. The UI talks to it through a command channel and reads events
//! back, the same shape as the OSC link.

pub mod api;
pub mod notice;
pub mod protocol;
#[cfg(test)]
pub mod test_server;

use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use tokio::sync::{mpsc, watch};

use crate::config::Config;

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
pub enum Event {
    /// Ready for commands. `verified` is false when the key check could not
    /// give an answer either way.
    Connected {
        detail: String,
        verified: bool,
    },
    /// Commands that arrived during the key check and were thrown away, so
    /// they cannot fire late.
    Discarded {
        count: usize,
    },
    Sent {
        op: Op,
        intensity: u8,
        duration_secs: u8,
    },
    /// The API's response, so the UI can pair it with the command it answers.
    Ack {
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
    pub creds: Creds,
    pub operate_url: String,
    pub account_url: String,
    /// How long the key check may take before it counts as unanswered.
    pub check_timeout: Duration,
}

impl Start {
    pub fn from_config(config: &Config) -> Self {
        Self {
            creds: Creds {
                username: config.account.username.clone(),
                apikey: config.account.apikey.clone(),
                name: config.account.name.clone(),
                code: config.account.code.clone(),
            },
            operate_url: protocol::operate_by_share_url(&config.account.code),
            account_url: protocol::ACCOUNT_URL.to_owned(),
            check_timeout: Duration::from_secs(5),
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
                runtime.block_on(api::run(start, command_rx, event_tx, shutdown_rx));
                // Dropping the runtime would wait for a stuck DNS lookup, and
                // disarming waits for this thread.
                runtime.shutdown_background();
            })?;

        Ok(Self {
            commands: command_tx,
            events: event_rx,
            shutdown: shutdown_tx,
            thread: Some(thread),
        })
    }

    /// A client with no worker behind it, for tests that feed events by hand.
    #[cfg(test)]
    pub fn idle() -> Self {
        Self {
            commands: mpsc::unbounded_channel().0,
            events: channel().1,
            shutdown: watch::channel(false).0,
            thread: None,
        }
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
    if config.account.code.trim().is_empty() {
        return Err(StartError::Disabled(
            "no share code (press 2, enter on the field)".to_owned(),
        ));
    }
    Client::spawn(Start::from_config(config))
        .map_err(|err| StartError::Failed(format!("worker: {err}")))
}

pub(crate) fn emit(events: &Sender<Event>, event: Event) {
    let _ = events.send(event);
}
