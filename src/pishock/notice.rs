//! Opt-in notification beeps.
//!
//! A beep is the only PiShock send the bridge allows while it is not armed,
//! and the only one `dry_run` does not stop. It gets its own worker so that
//! promise is structural rather than a policy: this module cannot express a
//! shock or a vibrate, because there is no operation to choose. Every request
//! is `Operation 2`, 1 s, 1 %.
//!
//! The worker is created only when `notify_beep` is on and the credentials are
//! complete. The app keeps one beep in flight at a time and at most one per
//! second, so a spammed contact pulse cannot turn into a stream of requests.

use std::sync::mpsc::{Receiver, Sender, SyncSender, channel, sync_channel};
use std::time::Duration;

use crate::config::Config;
use crate::pishock::{Command, Op, protocol};

/// The outcome of one beep, with the reason it was sent so a single log line
/// can carry both.
#[derive(Debug, Clone)]
pub struct NoticeResult {
    pub reason: String,
    pub ok: bool,
    pub detail: String,
}

pub struct Notifier {
    jobs: SyncSender<String>,
    results: Receiver<NoticeResult>,
}

impl Notifier {
    pub fn spawn(config: &Config) -> std::io::Result<Self> {
        let (jobs, incoming) = sync_channel::<String>(1);
        let (result_tx, results) = channel();
        let url = protocol::operate_by_share_url(&config.account.code);
        let apikey = config.account.apikey.clone();
        let user = config.account.username.clone();
        let name = config.account.name.clone();

        std::thread::Builder::new()
            .name("pishock-notice".into())
            .spawn(move || worker(incoming, result_tx, url, apikey, user, name))?;

        Ok(Self { jobs, results })
    }

    /// Queue one beep. `false` when the worker is gone or its slot is full.
    pub fn notice(&self, reason: &str) -> bool {
        self.jobs.try_send(reason.to_owned()).is_ok()
    }

    pub fn try_recv(&self) -> Option<NoticeResult> {
        self.results.try_recv().ok()
    }
}

fn worker(
    jobs: Receiver<String>,
    results: Sender<NoticeResult>,
    url: String,
    apikey: String,
    user: String,
    name: String,
) {
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(err) => {
            fail(&jobs, &results, format!("beep worker: {err}"));
            return;
        }
    };
    let client = match reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .build()
    {
        Ok(client) => client,
        Err(err) => {
            fail(&jobs, &results, format!("beep client: {err}"));
            return;
        }
    };

    while let Ok(reason) = jobs.recv() {
        let (ok, detail) = runtime.block_on(beep(&client, &url, &apikey, &user, &name));
        let _ = results.send(NoticeResult { reason, ok, detail });
    }
}

/// Report a worker that could not be built against the first queued job, so
/// the app is not left waiting on a result that will never come.
fn fail(jobs: &Receiver<String>, results: &Sender<NoticeResult>, detail: String) {
    if let Ok(reason) = jobs.recv() {
        let _ = results.send(NoticeResult {
            reason,
            ok: false,
            detail,
        });
    }
}

async fn beep(
    client: &reqwest::Client,
    url: &str,
    apikey: &str,
    user: &str,
    name: &str,
) -> (bool, String) {
    if apikey.trim().is_empty() || user.trim().is_empty() {
        return (false, "no username or API key".to_owned());
    }
    let command = Command {
        op: Op::Beep,
        intensity: 1,
        duration_secs: 1,
    };
    let body = protocol::operate_body(name, &command);

    match client
        .post(url)
        .header("X-PiShock-Api-Key", apikey)
        .header("X-PiShock-UserId", user)
        .json(&body)
        .send()
        .await
    {
        Ok(response) => {
            let status = response.status();
            let text = response.text().await.unwrap_or_default();
            if status.is_success() {
                (true, text.trim().to_owned())
            } else {
                (false, format!("{status}: {}", text.trim()))
            }
        }
        Err(err) => (false, format!("request: {err}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_notice_is_a_beep_on_the_wire() {
        let command = Command {
            op: Op::Beep,
            intensity: 1,
            duration_secs: 1,
        };
        let body = protocol::operate_body("VRCOSCSHOCK", &command);
        assert_eq!(body["Operation"], 2, "{body}");
        assert_eq!(body["Duration"], 1000);
        assert_eq!(body["IntensityAsPercentage"], true);
    }
}
