use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use serde_json::Value;

use crate::config::{Paths, Settings};
use crate::util::pairing_code;

#[derive(Clone, Debug)]
pub struct PairOutcome {
    pub chat_id: i64,
    pub user_id: i64,
    pub username: String,
}

/// Long-poll `getUpdates` until a private chat sends `code`. This is a blocking
/// helper because both the TUI and the headless setup run it on a worker
/// thread. The bot token is never included in returned errors.
pub fn wait_for_pair(
    token: &str,
    code: &str,
    timeout: Duration,
    cancel: &AtomicBool,
) -> Result<PairOutcome> {
    let client = reqwest::blocking::Client::builder()
        .user_agent(concat!("newsy/", env!("CARGO_PKG_VERSION")))
        .timeout(Duration::from_secs(35))
        .build()
        .context("create Telegram client")?;
    let deadline = Instant::now() + timeout;
    let mut offset: i64 = 0;

    while Instant::now() < deadline {
        if cancel.load(Ordering::Relaxed) {
            bail!("pairing cancelled");
        }
        let response = client
            .get(format!("https://api.telegram.org/bot{token}/getUpdates"))
            .query(&[
                ("offset", offset.to_string()),
                ("timeout", "25".to_string()),
                ("allowed_updates", "[\"message\"]".to_string()),
            ])
            .send();
        let response = match response {
            Ok(response) => response,
            Err(_) => {
                std::thread::sleep(Duration::from_secs(2));
                continue;
            }
        };
        let status = response.status();
        let body: Value = match response.json() {
            Ok(value) => value,
            Err(_) => {
                std::thread::sleep(Duration::from_secs(2));
                continue;
            }
        };
        if !status.is_success() || !body["ok"].as_bool().unwrap_or(false) {
            let description = body["description"]
                .as_str()
                .unwrap_or("Telegram rejected the bot token");
            if description.to_ascii_lowercase().contains("conflict") {
                bail!(
                    "Telegram is already being polled by another process. \
Stop `newsy run` before pairing, then try again."
                );
            }
            bail!("Telegram error: {description}");
        }
        if let Some(updates) = body["result"].as_array() {
            for update in updates {
                if let Some(id) = update["update_id"].as_i64() {
                    offset = offset.max(id + 1);
                }
                let message = &update["message"];
                let text = message["text"].as_str().unwrap_or("").trim();
                let chat_type = message["chat"]["type"].as_str().unwrap_or("");
                if text.eq_ignore_ascii_case(code) && chat_type == "private" {
                    let chat_id = message["chat"]["id"].as_i64().unwrap_or(0);
                    let user_id = message["from"]["id"].as_i64().unwrap_or(0);
                    if chat_id == 0 || user_id == 0 {
                        continue;
                    }
                    let username = message["from"]["username"]
                        .as_str()
                        .map(|name| format!("@{name}"))
                        .unwrap_or_else(|| format!("user {user_id}"));
                    return Ok(PairOutcome {
                        chat_id,
                        user_id,
                        username,
                    });
                }
            }
        }
    }
    bail!("pairing timed out; run the command again for a fresh code")
}

pub fn apply_pairing(settings: &mut Settings, outcome: &PairOutcome) {
    settings.config.delivery.telegram.paired_chat_id = Some(outcome.chat_id);
    settings.config.delivery.telegram.paired_user_id = Some(outcome.user_id);
}

pub fn send_confirmation(settings: &Settings, chat_id: i64) -> Result<()> {
    let token = settings.telegram_token()?;
    let client = reqwest::blocking::Client::builder()
        .user_agent(concat!("newsy/", env!("CARGO_PKG_VERSION")))
        .timeout(Duration::from_secs(15))
        .build()?;
    let response = client
        .post(format!("https://api.telegram.org/bot{token}/sendMessage"))
        .json(&serde_json::json!({
            "chat_id": chat_id,
            "text": format!(
                "Newsy is paired. Send /help for commands. \
        Your first scheduled briefing is at {} ({}).",
                settings.config.schedule.send_time,
                settings.config.schedule.timezone
            )
        }))
        .send()
        .context("send Telegram confirmation")?;
    if !response.status().is_success() {
        bail!("paired, but the Telegram confirmation could not be sent");
    }
    Ok(())
}

/// `newsy pair`: pair an existing install without re-entering provider keys.
pub async fn run_cli(paths: Paths) -> Result<()> {
    tokio::task::spawn_blocking(move || -> Result<()> {
        let mut settings = Settings::load(paths)?;
        settings.validate()?;
        let token = settings.telegram_token()?.to_string();
        if settings.paired_chat().is_some() {
            println!(
                "Re-pairing will replace the current chat ({}).",
                settings.paired_chat().unwrap_or_default()
            );
        }
        let code = pairing_code();
        println!("Send this code to your Newsy bot in a private chat:\n\n    {code}\n");
        println!("Waiting up to 10 minutes...");
        let outcome = wait_for_pair(
            &token,
            &code,
            Duration::from_secs(600),
            &AtomicBool::new(false),
        )?;
        apply_pairing(&mut settings, &outcome);
        settings.save_config()?;
        println!(
            "Paired {} (chat {}). Configuration saved.",
            outcome.username, outcome.chat_id
        );
        if let Err(error) = send_confirmation(&settings, outcome.chat_id) {
            eprintln!("warning: {error}");
        }
        Ok(())
    })
    .await
    .context("pairing task panicked")??;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn applying_a_pairing_updates_and_persists() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::for_home(dir.path());
        let mut settings = Settings::load_with_env(paths.clone(), |_| None).unwrap();
        apply_pairing(
            &mut settings,
            &PairOutcome {
                chat_id: 42,
                user_id: 7,
                username: "@example".into(),
            },
        );
        settings.save_config().unwrap();
        let loaded = Settings::load_with_env(paths, |_| None).unwrap();
        assert_eq!(loaded.config.delivery.telegram.paired_chat_id, Some(42));
        assert_eq!(loaded.config.delivery.telegram.paired_user_id, Some(7));
    }
}
