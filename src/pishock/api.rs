//! The PiShock v1 API: one key check when the bridge arms, then one operate
//! request per command, addressed by the share code. No connection is held.

use std::sync::mpsc::Sender;
use std::time::Duration;

use tokio::sync::mpsc::UnboundedReceiver;
use tokio::sync::watch;

use crate::pishock::{Command, Event, Start, emit, protocol};

enum KeyCheck {
    Accepted,
    Rejected(String),
    /// The check could not answer; carry on rather than block, so a problem
    /// with that one endpoint cannot stop the bridge from arming.
    Unknown(String),
}

/// Ask the API whether it knows the key. Read-only: it cannot operate a
/// shocker. Redirects are not followed, so the key stays with the API host.
async fn check_key(start: &Start) -> KeyCheck {
    let client = match reqwest::Client::builder()
        .timeout(start.check_timeout)
        .redirect(reqwest::redirect::Policy::none())
        .build()
    {
        Ok(client) => client,
        Err(err) => return KeyCheck::Unknown(format!("http client: {err}")),
    };

    let response = client
        .get(&start.account_url)
        .header("X-PiShock-Api-Key", &start.creds.apikey)
        .header("X-PiShock-UserId", &start.creds.username)
        .send()
        .await;

    match response {
        Ok(response) => judge(response.status().as_u16()),
        Err(err) if err.is_timeout() => KeyCheck::Unknown("API key check timed out".to_owned()),
        Err(err) => KeyCheck::Unknown(format!("API key check failed: {}", err.without_url())),
    }
}

fn judge(status: u16) -> KeyCheck {
    match status {
        200..=299 => KeyCheck::Accepted,
        401 | 403 => KeyCheck::Rejected(format!(
            "PiShock rejected the API key ({status}); check your API key"
        )),
        other => KeyCheck::Unknown(format!("API key check returned {other}")),
    }
}

pub async fn run(
    start: Start,
    mut commands: UnboundedReceiver<Command>,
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
                Event::Unavailable {
                    reason: format!("http client: {err}"),
                },
            );
            return;
        }
    };

    let check = tokio::select! {
        // Disarming must not wait for the answer.
        _ = shutdown.changed() => return,
        check = check_key(&start) => check,
    };

    // Whatever queued up meanwhile is stale: sent now it would fire late, and
    // back to back, because the cooldown only starts once a command is sent.
    let mut count = 0;
    while commands.try_recv().is_ok() {
        count += 1;
    }
    if count > 0 {
        emit(&events, Event::Discarded { count });
    }

    let code = tail(&start.creds.code);
    let (detail, verified) = match check {
        KeyCheck::Accepted => (format!("API key ok · code {code}"), true),
        KeyCheck::Unknown(reason) => (format!("{reason}; carrying on · code {code}"), false),
        KeyCheck::Rejected(reason) => {
            emit(&events, Event::Unavailable { reason });
            return;
        }
    };
    emit(&events, Event::Connected { detail, verified });

    send_commands(&client, &start, commands, &events, shutdown).await;
}

async fn send_commands(
    client: &reqwest::Client,
    start: &Start,
    mut commands: UnboundedReceiver<Command>,
    events: &Sender<Event>,
    mut shutdown: watch::Receiver<bool>,
) {
    loop {
        let command = tokio::select! {
            // In order: once disarmed, a waiting command must not go out.
            biased;
            _ = shutdown.changed() => return,
            command = commands.recv() => command,
        };
        let Some(command) = command else {
            return;
        };
        tokio::select! {
            biased;
            // Disarming must not wait for the answer. The request may already
            // have reached PiShock, so the command itself can still happen.
            _ = shutdown.changed() => return,
            () = operate(client, start, &command, events) => {}
        }
    }
}

async fn operate(
    client: &reqwest::Client,
    start: &Start,
    command: &Command,
    events: &Sender<Event>,
) {
    let body = protocol::operate_body(&start.creds.name, command);

    // The v1 API requires both headers: the API key and the username
    // (X-PiShock-UserId carries the username, not the numeric id — confirmed
    // against the python-pishock v3 PR).
    let response = client
        .post(&start.operate_url)
        .header("X-PiShock-Api-Key", &start.creds.apikey)
        .header("X-PiShock-UserId", &start.creds.username)
        .json(&body)
        .send()
        .await;

    match response {
        Ok(response) => {
            let status = response.status();
            let text = response.text().await.unwrap_or_default();
            // Sent first so the UI can pair the acknowledgement with the
            // command that produced it.
            emit(
                events,
                Event::Sent {
                    op: command.op,
                    intensity: command.intensity,
                    duration_secs: command.duration_secs,
                },
            );
            let (text, error) = if status.is_success() {
                (text.trim().to_owned(), false)
            } else {
                (format!("{status}: {}", text.trim()), true)
            };
            emit(events, Event::Ack { text, error });
        }
        Err(err) => emit(
            events,
            Event::Failed {
                reason: format!("request: {err}"),
            },
        ),
    }
}

fn tail(code: &str) -> String {
    if code.len() <= 4 {
        return code.to_owned();
    }
    format!("…{}", &code[code.len() - 4..])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pishock::test_server::{server, slow_server};
    use crate::pishock::{Client, Creds, Op};
    use std::net::TcpListener;
    use std::time::Instant;

    fn start(base: &str) -> Start {
        Start {
            creds: Creds {
                username: "user".into(),
                apikey: "key".into(),
                name: "VRCOSCSHOCK".into(),
                code: "17519CD8GAP".into(),
            },
            operate_url: format!("{base}/operate"),
            account_url: format!("{base}/account"),
            check_timeout: Duration::from_secs(5),
        }
    }

    fn vibrate() -> Command {
        Command {
            op: Op::Vibrate,
            intensity: 1,
            duration_secs: 1,
        }
    }

    fn next(client: &Client) -> Event {
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if let Some(event) = client.try_recv() {
                return event;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("no event from the worker");
    }

    #[test]
    fn a_good_key_is_verified_with_one_read_only_request() {
        let (base, requests) = server(200, Duration::ZERO);
        let client = Client::spawn(start(&base)).unwrap();
        match next(&client) {
            Event::Connected { detail, verified } => {
                assert!(verified);
                assert_eq!(detail, "API key ok · code …8GAP");
            }
            other => panic!("{other:?}"),
        }
        let head = requests.recv().unwrap();
        assert!(head.starts_with("get /account "), "{head}");
        assert!(head.contains("x-pishock-api-key: key"), "{head}");
        assert!(head.contains("x-pishock-userid: user"), "{head}");
        assert!(requests.try_recv().is_err(), "more than one request");
    }

    #[test]
    fn a_rejected_key_stops_the_worker() {
        for status in [401, 403] {
            let (base, _requests) = server(status, Duration::ZERO);
            let client = Client::spawn(start(&base)).unwrap();
            match next(&client) {
                Event::Unavailable { reason } => {
                    assert!(reason.contains(&status.to_string()), "{reason}");
                    assert!(reason.contains("check your API key"), "{reason}");
                }
                other => panic!("{status}: {other:?}"),
            }
        }
    }

    #[test]
    fn an_answer_that_is_not_about_the_key_carries_on_unverified() {
        // 302 also proves the key is not taken along to another address.
        for status in [302, 404, 429, 500] {
            let (base, requests) = server(status, Duration::ZERO);
            let client = Client::spawn(start(&base)).unwrap();
            match next(&client) {
                Event::Connected { detail, verified } => {
                    assert!(!verified, "{status}");
                    assert!(detail.contains(&status.to_string()), "{detail}");
                }
                other => panic!("{status}: {other:?}"),
            }
            assert!(requests.recv().unwrap().starts_with("get /account "));
            assert!(requests.try_recv().is_err(), "{status}: extra request");
        }
    }

    #[test]
    fn no_answer_carries_on_unverified() {
        let (base, _requests) = server(200, Duration::from_secs(2));
        let mut slow = start(&base);
        slow.check_timeout = Duration::from_millis(100);
        let client = Client::spawn(slow).unwrap();
        match next(&client) {
            Event::Connected { detail, verified } => {
                assert!(!verified);
                assert!(detail.contains("timed out"), "{detail}");
            }
            other => panic!("{other:?}"),
        }

        // A port that was just released refuses the connection.
        let port = {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            listener.local_addr().unwrap().port()
        };
        let client = Client::spawn(start(&format!("http://127.0.0.1:{port}"))).unwrap();
        assert!(matches!(
            next(&client),
            Event::Connected {
                verified: false,
                ..
            }
        ));
    }

    #[test]
    fn commands_during_the_check_are_discarded_and_later_ones_sent() {
        // 404 rather than 200: the worker carries on, which is the case where
        // a held queue would have been released.
        let (base, requests) = server(404, Duration::from_millis(300));
        let client = Client::spawn(start(&base)).unwrap();
        assert!(requests.recv().unwrap().starts_with("get /account "));
        assert!(client.send(vibrate()));
        assert!(client.send(vibrate()));

        assert!(matches!(next(&client), Event::Discarded { count: 2 }));
        assert!(matches!(next(&client), Event::Connected { .. }));

        assert!(client.send(vibrate()));
        assert!(matches!(next(&client), Event::Sent { .. }));
        assert!(matches!(next(&client), Event::Ack { error: false, .. }));
        let request = requests.recv().unwrap();
        assert!(request.starts_with("post /operate "), "{request}");
        assert!(request.contains("x-pishock-api-key: key"), "{request}");
        assert!(request.contains("x-pishock-userid: user"), "{request}");
        assert!(request.contains("\"operation\":1"), "{request}");
        assert!(requests.try_recv().is_err(), "a held command was sent");
    }

    #[test]
    fn disarming_does_not_wait_for_the_check() {
        let (base, requests) = server(200, Duration::from_secs(3));
        let client = Client::spawn(start(&base)).unwrap();
        requests.recv().unwrap();
        let began = Instant::now();
        drop(client);
        assert!(began.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn disarming_does_not_wait_for_a_command_and_drops_the_queue() {
        let (base, requests) = slow_server(200, Duration::ZERO, Duration::from_secs(2));
        let client = Client::spawn(start(&base)).unwrap();
        assert!(matches!(next(&client), Event::Connected { .. }));
        assert!(requests.recv().unwrap().starts_with("get /account "));
        for _ in 0..8 {
            assert!(client.send(vibrate()));
        }
        assert!(requests.recv().unwrap().starts_with("post /operate "));

        let began = Instant::now();
        drop(client);
        assert!(began.elapsed() < Duration::from_secs(1));
        // Past the first answer, when a queued command would have followed.
        assert!(
            requests.recv_timeout(Duration::from_millis(2500)).is_err(),
            "a queued command was sent after disarming"
        );
    }

    #[test]
    fn a_disarm_wins_over_a_command_that_is_already_waiting() {
        let (base, requests) = server(200, Duration::ZERO);
        let start = start(&base);
        let client = reqwest::Client::new();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        // Repeated because an unordered `select!` picks at random.
        for _ in 0..50 {
            let (command_tx, command_rx) = tokio::sync::mpsc::unbounded_channel();
            let (event_tx, _events) = std::sync::mpsc::channel();
            let (shutdown_tx, shutdown_rx) = watch::channel(false);
            command_tx.send(vibrate()).unwrap();
            shutdown_tx.send(true).unwrap();
            runtime.block_on(send_commands(
                &client,
                &start,
                command_rx,
                &event_tx,
                shutdown_rx,
            ));
        }
        assert!(requests.try_recv().is_err(), "sent after disarming");
    }
}
