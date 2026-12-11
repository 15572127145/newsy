use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Duration as ChronoDuration, LocalResult, TimeZone, Utc};
use chrono_tz::Tz;

use crate::service::{App, Job};
use crate::util::local_date;

/// First occurrence of the configured wall-clock time strictly after `now`.
/// On a spring-forward gap the first valid minute is used; on a fall-back fold
/// the earlier occurrence is used.
pub fn next_slot(now: DateTime<Utc>, tz: Tz, hour: u32, minute: u32) -> Option<DateTime<Utc>> {
    let local = now.with_timezone(&tz);
    for day in 0..=8 {
        let date = local.date_naive() + ChronoDuration::days(day);
        let Some(naive) = date.and_hms_opt(hour, minute, 0) else {
            continue;
        };
        let Some(candidate) = resolve_local(tz, naive) else {
            continue;
        };
        let candidate = candidate.with_timezone(&Utc);
        if candidate > now {
            return Some(candidate);
        }
    }
    None
}

fn resolve_local(tz: Tz, naive: chrono::NaiveDateTime) -> Option<DateTime<Tz>> {
    match tz.from_local_datetime(&naive) {
        LocalResult::Single(dt) => Some(dt),
        LocalResult::Ambiguous(earlier, later) => {
            Some(if earlier <= later { earlier } else { later })
        }
        LocalResult::None => {
            for minutes in 1..=180 {
                let shifted = naive + ChronoDuration::minutes(minutes);
                match tz.from_local_datetime(&shifted) {
                    LocalResult::Single(dt) => return Some(dt),
                    LocalResult::Ambiguous(earlier, _) => return Some(earlier),
                    LocalResult::None => {}
                }
            }
            None
        }
    }
}

pub async fn run(app: Arc<App>) {
    let mut rx = app.settings_receiver();
    loop {
        let settings = rx.borrow_and_update().clone();
        if settings.config.schedule.paused {
            app.set_next_run(None).await;
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs(60)) => {}
                changed = rx.changed() => {
                    if changed.is_err() {
                        break;
                    }
                }
            }
            continue;
        }
        let tz = match settings.timezone() {
            Ok(tz) => tz,
            Err(error) => {
                tracing::error!(error = %error, "invalid timezone; scheduler waiting for a settings change");
                app.set_next_run(None).await;
                if rx.changed().await.is_err() {
                    break;
                }
                continue;
            }
        };
        let (hour, minute) = match settings.send_time() {
            Ok(time) => time,
            Err(error) => {
                tracing::error!(error = %error, "invalid send time; scheduler waiting for a settings change");
                app.set_next_run(None).await;
                if rx.changed().await.is_err() {
                    break;
                }
                continue;
            }
        };
        let Some(next) = next_slot(Utc::now(), tz, hour, minute) else {
            tracing::error!("could not compute the next scheduled run");
            if rx.changed().await.is_err() {
                break;
            }
            continue;
        };
        app.set_next_run(Some(next)).await;
        tracing::info!(
            next = %next.with_timezone(&tz).format("%Y-%m-%d %H:%M %Z"),
            "next scheduled run"
        );

        let wait = (next - Utc::now()).to_std().unwrap_or_default();
        tokio::select! {
            _ = tokio::time::sleep(wait) => {}
            changed = rx.changed() => {
                if changed.is_err() {
                    break;
                }
                continue;
            }
        }

        let current = app.settings().await;
        if current.config.schedule.paused {
            continue;
        }
        let now = Utc::now();
        if now - next > ChronoDuration::minutes(15) {
            tracing::warn!(slot = %next, "missed the scheduled slot by more than 15 minutes; skipping");
            continue;
        }
        let tz = match current.timezone() {
            Ok(tz) => tz,
            Err(_) => continue,
        };
        let slot_date = local_date(tz, next);
        match app.store.claim_slot(&slot_date).await {
            Ok(true) => {
                tracing::info!(slot_date, "scheduled run claimed");
                if !app.enqueue(Job::Report {
                    trigger: "scheduled".to_string(),
                }) {
                    tracing::error!("job queue is full; scheduled run dropped");
                    app.set_next_run(None).await;
                }
            }
            Ok(false) => {
                tracing::info!(slot_date, "scheduled slot already handled");
            }
            Err(error) => {
                tracing::error!(error = %error, "could not claim scheduled slot");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn utc(text: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(text)
            .unwrap()
            .with_timezone(&Utc)
    }

    #[test]
    fn computes_the_next_regular_slot() {
        let tz: Tz = "Australia/Melbourne".parse().unwrap();
        let now = utc("2026-12-10T22:00:00Z"); // 09:00 Melbourne
        let next = next_slot(now, tz, 10, 0).unwrap();
        assert_eq!(
            next.with_timezone(&tz).format("%Y-%m-%d %H:%M").to_string(),
            "2026-12-11 10:00"
        );
    }

    #[test]
    fn spring_forward_uses_the_first_valid_minute() {
        let tz: Tz = "Australia/Melbourne".parse().unwrap();
        // 2026-10-04 02:00-03:00 does not exist in Melbourne.
        let now = utc("2026-10-03T13:00:00Z");
        let next = next_slot(now, tz, 2, 30).unwrap();
        let local = next.with_timezone(&tz);
        assert_eq!(
            local.format("%Y-%m-%d %H:%M").to_string(),
            "2026-10-04 03:00"
        );
    }

    #[test]
    fn fall_back_uses_the_earlier_occurrence() {
        let tz: Tz = "Australia/Melbourne".parse().unwrap();
        let now = utc("2026-04-04T14:00:00Z"); // 01:00 AEDT
        let next = next_slot(now, tz, 2, 30).unwrap();
        assert_eq!(next.to_rfc3339(), "2026-04-04T15:30:00+00:00");
        assert_eq!(next.with_timezone(&tz).format("%H:%M").to_string(), "02:30");
    }

    #[test]
    fn already_passed_time_rolls_to_tomorrow() {
        let tz: Tz = "Australia/Melbourne".parse().unwrap();
        let now = utc("2026-12-11T00:30:00Z"); // 11:30 Melbourne, after 10:00
        let next = next_slot(now, tz, 10, 0).unwrap();
        assert_eq!(
            next.with_timezone(&tz).format("%Y-%m-%d").to_string(),
            "2026-12-12"
        );
    }
}
