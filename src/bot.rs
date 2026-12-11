use std::sync::Arc;

use anyhow::{Context, Result, anyhow};
use chrono::Utc;
use teloxide::payloads::{AnswerCallbackQuerySetters, SendMessageSetters};
use teloxide::prelude::*;
use teloxide::types::{CallbackQuery, InlineKeyboardButton, InlineKeyboardMarkup, Message};

use crate::config::Settings;
use crate::delivery::telegram::TelegramChannel;
use crate::delivery::{DeliveryChannel, DeliveryRequest};
use crate::report::Briefing;
use crate::scheduler;
use crate::service::{App, Job};
use crate::util::{
    day_bounds_utc, format_usd, month_start_utc, parse_send_time, parse_timezone, week_start_utc,
};

type HandlerResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;

const HELP: &str = "\
Newsy commands

/now - generate a briefing now
/ask [question] - research a news question and answer here
/schedule [HH:MM] [timezone] - show or change the daily send time
/sections - choose which report sections are included
/region [label] - set the news region, e.g. AU or US
/language [tag] - set the output language, e.g. en-AU
/interests [a, b] - show or set the topics you care about
/length [short|standard|deep] - set briefing length
/tone [neutral|analytical|conversational] - set tone
/preferences - show the reader profile
/pause - stop scheduled briefings
/resume - restart scheduled briefings
/status - next run, settings and last result
/cost - estimated spend today, this week and this month
/history - list past briefings and re-open one

Send any question about the news here and I will research it. You can also
reply to a story for context, or use /ask explicitly.
API keys are never shown or changed here; run `newsy setup` on the host.";

pub async fn run(app: Arc<App>, bot: Bot) -> Result<()> {
    let handler = dptree::entry()
        .branch(Update::filter_message().endpoint(handle_message))
        .branch(Update::filter_callback_query().endpoint(handle_callback));
    Dispatcher::builder(bot, handler)
        .dependencies(dptree::deps![app])
        .enable_ctrlc_handler()
        .build()
        .dispatch()
        .await;
    Ok(())
}

fn authorized(settings: &Settings, chat_id: i64, user_id: u64) -> bool {
    let telegram = &settings.config.delivery.telegram;
    let user_matches = telegram
        .paired_user_id
        .map(|id| id >= 0 && id as u64 == user_id)
        .unwrap_or(false);
    telegram.paired_chat_id == Some(chat_id) && user_matches
}

async fn handle_message(app: Arc<App>, bot: Bot, msg: Message) -> HandlerResult {
    let Some(user) = msg.from.as_ref() else {
        return Ok(());
    };
    let chat_id = msg.chat.id.0;
    let user_id = user.id.0;
    let settings = app.settings().await;
    if !authorized(&settings, chat_id, user_id) {
        tracing::warn!(
            chat_id,
            user_id,
            username = %user.username.clone().unwrap_or_default(),
            "ignoring message from unpaired chat"
        );
        return Ok(());
    }

    let Some(text) = msg.text().or_else(|| msg.caption()) else {
        return Ok(());
    };
    let text = text.trim();

    if let Some(reply) = msg.reply_to_message()
        && !text.starts_with('/')
    {
        let replied_id = i64::from(reply.id.0);
        match app.store.reply_context(chat_id, replied_id).await {
            Ok(Some(context)) => {
                if app.enqueue(Job::Followup {
                    chat_id,
                    question: text.to_string(),
                    context: context.excerpt,
                }) {
                    send_text(&bot, chat_id, "Researching that. I'll answer here shortly.").await?;
                } else {
                    send_text(
                        &bot,
                        chat_id,
                        "I'm busy with another run. Try again in a minute.",
                    )
                    .await?;
                }
            }
            Ok(None) => {
                let context = latest_report_context(&app).await;
                enqueue_question(&app, &bot, chat_id, text.to_string(), context).await?;
            }
            Err(error) => {
                tracing::warn!(error = %error, "could not look up replied message");
                send_text(&bot, chat_id, "I couldn't look up that message. Try again.").await?;
            }
        }
        return Ok(());
    }

    let Some((command, args)) = parse_command(text) else {
        send_text(&bot, chat_id, "Unknown message. Send /help for commands.").await?;
        return Ok(());
    };

    match command.as_str() {
        "start" | "help" => send_text(&bot, chat_id, HELP).await?,
        "now" => {
            if app.enqueue(Job::Report {
                trigger: "manual".to_string(),
            }) {
                send_text(
                    &bot,
                    chat_id,
                    "Working on it. I'll send the briefing here when it's ready.",
                )
                .await?;
            } else {
                send_text(
                    &bot,
                    chat_id,
                    "A run is already in progress. Try again shortly.",
                )
                .await?;
            }
        }
        "schedule" => handle_schedule(&app, &bot, chat_id, &settings, &args).await?,
        "sections" => handle_sections(&app, &bot, chat_id, &settings).await?,
        "region" => {
            let region = args.trim();
            if region.is_empty() {
                send_text(
                    &bot,
                    chat_id,
                    &format!("Current region: {}", settings.config.region),
                )
                .await?;
            } else if !valid_label(region) {
                send_text(
                    &bot,
                    chat_id,
                    "Region must be a short label such as AU, US or Global.",
                )
                .await?;
            } else {
                update_and_reply(
                    &app,
                    &bot,
                    chat_id,
                    |s| {
                        s.config.region = region.to_string();
                        Ok(())
                    },
                    &format!("Region set to {region}."),
                )
                .await?;
            }
        }
        "language" => {
            let language = args.trim();
            if language.is_empty() {
                send_text(
                    &bot,
                    chat_id,
                    &format!("Current language: {}", settings.config.language),
                )
                .await?;
            } else if !valid_label(language) {
                send_text(
                    &bot,
                    chat_id,
                    "Language must be a tag such as en-AU, fr or es-ES.",
                )
                .await?;
            } else {
                update_and_reply(
                    &app,
                    &bot,
                    chat_id,
                    |s| {
                        s.config.language = language.to_string();
                        Ok(())
                    },
                    &format!(
                        "Output language set to {language}. Briefings are written in this language."
                    ),
                )
                .await?;
            }
        }
        "pause" => {
            update_and_reply(
                &app,
                &bot,
                chat_id,
                |s| {
                    s.config.schedule.paused = true;
                    Ok(())
                },
                "Scheduled briefings paused. /now still works.",
            )
            .await?;
        }
        "resume" => {
            update_and_reply(
                &app,
                &bot,
                chat_id,
                |s| {
                    s.config.schedule.paused = false;
                    Ok(())
                },
                "Scheduled briefings resumed.",
            )
            .await?;
        }
        "interests" => {
            let interests = split_list(&args);
            if interests.is_empty() {
                let current = if settings.config.interests.is_empty() {
                    "general news".to_string()
                } else {
                    settings.config.interests.join(", ")
                };
                send_text(&bot, chat_id, &format!("Interests: {current}")).await?;
            } else {
                update_and_reply(
                    &app,
                    &bot,
                    chat_id,
                    |s| {
                        s.config.interests = interests.clone();
                        Ok(())
                    },
                    &format!("Interests set to: {}", interests.join(", ")),
                )
                .await?;
            }
        }
        "length" => {
            let value = args.trim().to_ascii_lowercase();
            if value.is_empty() {
                send_text(
                    &bot,
                    chat_id,
                    &format!("Briefing length: {}", settings.config.report.length),
                )
                .await?;
            } else if !matches!(value.as_str(), "short" | "standard" | "deep") {
                send_text(&bot, chat_id, "Use /length short, standard or deep.").await?;
            } else {
                let value = value.clone();
                update_and_reply(
                    &app,
                    &bot,
                    chat_id,
                    |s| {
                        s.config.report.length = value.clone();
                        Ok(())
                    },
                    &format!("Briefing length set to {value}."),
                )
                .await?;
            }
        }
        "tone" => {
            let value = args.trim().to_ascii_lowercase();
            if value.is_empty() {
                send_text(
                    &bot,
                    chat_id,
                    &format!("Tone: {}", settings.config.report.tone),
                )
                .await?;
            } else if !matches!(value.as_str(), "neutral" | "analytical" | "conversational") {
                send_text(
                    &bot,
                    chat_id,
                    "Use /tone neutral, analytical or conversational.",
                )
                .await?;
            } else {
                let value = value.clone();
                update_and_reply(
                    &app,
                    &bot,
                    chat_id,
                    |s| {
                        s.config.report.tone = value.clone();
                        Ok(())
                    },
                    &format!("Tone set to {value}."),
                )
                .await?;
            }
        }
        "preferences" => {
            let text = format!(
                "Reader profile\nRegion: {}\nLanguage: {}\nInterests: {}\nAvoid: {}\nLength: {}\nTone: {}\nSections: {}",
                settings.config.region,
                settings.config.language,
                if settings.config.interests.is_empty() {
                    "general news".to_string()
                } else {
                    settings.config.interests.join(", ")
                },
                if settings.config.avoid.is_empty() {
                    "nothing specific".to_string()
                } else {
                    settings.config.avoid.join(", ")
                },
                settings.config.report.length,
                settings.config.report.tone,
                settings.config.report.enabled_sections.join(", ")
            );
            send_text(&bot, chat_id, &text).await?;
        }
        "status" => handle_status(&app, &bot, chat_id, &settings).await?,
        "cost" => handle_cost(&app, &bot, chat_id, &settings).await?,
        "history" => handle_history(&app, &bot, chat_id).await?,
        _ => send_text(&bot, chat_id, "Unknown command. Send /help for the list.").await?,
    }
    Ok(())
}

fn parse_command(text: &str) -> Option<(String, String)> {
    let rest = text.trim().strip_prefix('/')?;
    let mut parts = rest.splitn(2, char::is_whitespace);
    let name = parts.next()?.split('@').next()?.to_ascii_lowercase();
    if name.is_empty() {
        return None;
    }
    let args = parts.next().unwrap_or("").trim().to_string();
    Some((name, args))
}

async fn latest_report_context(app: &App) -> String {
    let Ok(history) = app.store.history(1).await else {
        return String::new();
    };
    let Some(summary) = history.into_iter().next() else {
        return String::new();
    };
    match app.store.get_report(summary.id).await {
        Ok(Some(report)) => report.markdown.chars().take(4000).collect(),
        _ => String::new(),
    }
}

async fn enqueue_question(
    app: &App,
    bot: &Bot,
    chat_id: i64,
    question: String,
    context: String,
) -> Result<()> {
    if question.trim().is_empty() {
        return send_text(bot, chat_id, "Send a question and I'll research it.").await;
    }
    if app.enqueue(Job::Followup {
        chat_id,
        question,
        context,
    }) {
        send_text(bot, chat_id, "Researching that. I'll answer here shortly.").await
    } else {
        send_text(
            bot,
            chat_id,
            "I'm busy with another run. Try again in a minute.",
        )
        .await
    }
}

fn split_list(value: &str) -> Vec<String> {
    value
        .split(',')
        .map(str::trim)
        .filter(|item| !item.is_empty())
        .map(ToString::to_string)
        .collect()
}

fn valid_label(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 32
        && value
            .chars()
            .all(|ch| ch.is_alphanumeric() || matches!(ch, '-' | '_' | '/'))
}

async fn update_and_reply<F>(
    app: &App,
    bot: &Bot,
    chat_id: i64,
    mutate: F,
    reply: &str,
) -> Result<()>
where
    F: FnOnce(&mut Settings) -> Result<()>,
{
    match app.change_config(mutate).await {
        Ok(()) => send_text(bot, chat_id, reply).await,
        Err(error) => {
            tracing::warn!(error = %error, "could not save settings");
            send_text(bot, chat_id, &format!("Could not save that: {error}")).await
        }
    }
}

async fn handle_schedule(
    app: &App,
    bot: &Bot,
    chat_id: i64,
    settings: &Settings,
    args: &str,
) -> Result<()> {
    if args.is_empty() {
        let tz = settings.timezone()?;
        let text = match scheduler::next_slot(
            Utc::now(),
            tz,
            settings.send_time()?.0,
            settings.send_time()?.1,
        ) {
            Some(next) => format!(
                "Daily briefing at {} ({}). Next run: {}.",
                settings.config.schedule.send_time,
                settings.config.schedule.timezone,
                next.with_timezone(&tz).format("%a %-d %b %Y %H:%M %Z")
            ),
            None => format!(
                "Daily briefing at {} ({}).",
                settings.config.schedule.send_time, settings.config.schedule.timezone
            ),
        };
        return send_text(bot, chat_id, &text).await;
    }
    let mut parts = args.split_whitespace();
    let Some(time) = parts.next() else {
        return send_text(bot, chat_id, "Usage: /schedule 10:00 Australia/Melbourne").await;
    };
    parse_send_time(time).map_err(|error| anyhow!("{error}"))?;
    let timezone = match parts.next() {
        Some(name) => {
            parse_timezone(name).map_err(|error| anyhow!("{error}"))?;
            name.to_string()
        }
        None => settings.config.schedule.timezone.clone(),
    };
    if parts.next().is_some() {
        return send_text(bot, chat_id, "Usage: /schedule 10:00 Australia/Melbourne").await;
    }
    let time_string = time.to_string();
    app.change_config(|s| {
        s.config.schedule.send_time = time_string.clone();
        s.config.schedule.timezone = timezone.clone();
        Ok(())
    })
    .await?;
    let tz = parse_timezone(&timezone)?;
    let (hour, minute) = parse_send_time(&time_string)?;
    let next = scheduler::next_slot(Utc::now(), tz, hour, minute);
    let text = match next {
        Some(next) => format!(
            "Scheduled for {} ({timezone}). Next run: {}.",
            time_string,
            next.with_timezone(&tz).format("%a %-d %b %Y %H:%M %Z")
        ),
        None => format!("Scheduled for {time_string} ({timezone})."),
    };
    send_text(bot, chat_id, &text).await
}

async fn handle_sections(app: &App, bot: &Bot, chat_id: i64, settings: &Settings) -> Result<()> {
    let briefing = Briefing::load(&app.paths.briefing(&settings.config))?;
    let (text, markup) = sections_view(&briefing, settings);
    bot.send_message(ChatId(chat_id), text)
        .reply_markup(markup)
        .await?;
    Ok(())
}

fn sections_view(briefing: &Briefing, settings: &Settings) -> (String, InlineKeyboardMarkup) {
    let enabled: Vec<&str> = settings
        .config
        .report
        .enabled_sections
        .iter()
        .map(String::as_str)
        .collect();
    let mut buttons: Vec<Vec<InlineKeyboardButton>> = Vec::new();
    for pair in briefing.sections.chunks(2) {
        let row = pair
            .iter()
            .map(|section| {
                let on = enabled.contains(&section.id.as_str());
                let label = format!("{} {}", if on { "on " } else { "off" }, section.title);
                InlineKeyboardButton::callback(label, format!("sec:{}", section.id))
            })
            .collect();
        buttons.push(row);
    }
    let text = format!(
        "Report sections (tap to toggle):\n{}",
        briefing
            .sections
            .iter()
            .map(|section| {
                format!(
                    "{} {}",
                    if enabled.contains(&section.id.as_str()) {
                        "on "
                    } else {
                        "off"
                    },
                    section.title
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    );
    (text, InlineKeyboardMarkup::new(buttons))
}

async fn handle_status(app: &App, bot: &Bot, chat_id: i64, settings: &Settings) -> Result<()> {
    let status = app.status().await;
    let tz = settings.timezone()?;
    let last = app.store.last_run().await.ok().flatten();
    let mut lines = vec!["Newsy status".to_string()];
    lines.push(format!(
        "Scheduler: {}",
        if settings.config.schedule.paused {
            "paused"
        } else if status.running {
            "running a briefing"
        } else {
            "active"
        }
    ));
    if let Some(next) = status.next_run {
        lines.push(format!(
            "Next run: {}",
            next.with_timezone(&tz).format("%a %-d %b %Y %H:%M %Z")
        ));
    } else if settings.config.schedule.paused {
        lines.push("Next run: none (paused)".to_string());
    } else {
        lines.push("Next run: calculating".to_string());
    }
    lines.push(format!(
        "Schedule: {} ({})",
        settings.config.schedule.send_time, settings.config.schedule.timezone
    ));
    lines.push(format!(
        "Region: {} | Language: {} | Sections: {}",
        settings.config.region,
        settings.config.language,
        settings.config.report.enabled_sections.join(", ")
    ));
    lines.push(format!(
        "Interests: {} | Length: {} | Tone: {}",
        if settings.config.interests.is_empty() {
            "general".to_string()
        } else {
            settings.config.interests.join(", ")
        },
        settings.config.report.length,
        settings.config.report.tone
    ));
    lines.push(format!(
        "Model: {} via {}",
        settings.config.llm.model, settings.config.llm.provider
    ));
    match last {
        Some(run) => {
            let when = run
                .finished_at
                .as_deref()
                .and_then(|value| chrono::DateTime::parse_from_rfc3339(value).ok())
                .map(|value| {
                    value
                        .with_timezone(&tz)
                        .format("%a %-d %b %H:%M %Z")
                        .to_string()
                })
                .unwrap_or_else(|| run.started_at.clone());
            let tokens = run.input_tokens + run.output_tokens;
            lines.push(format!(
                "Last run: {} at {} ({} tokens, ~{})",
                run.status,
                when,
                tokens,
                format_usd(run.cost_micros.max(0) as u64)
            ));
            if let Some(error) = run.error {
                lines.push(format!(
                    "Last error: {}",
                    error.chars().take(160).collect::<String>()
                ));
            }
        }
        None => lines.push("Last run: none yet".to_string()),
    }
    send_text(bot, chat_id, &lines.join("\n")).await
}

async fn handle_cost(app: &App, bot: &Bot, chat_id: i64, settings: &Settings) -> Result<()> {
    let tz = settings.timezone()?;
    let now = Utc::now();
    let (today, _) = day_bounds_utc(tz, now);
    let week = week_start_utc(tz, now);
    let month = month_start_utc(tz, now);
    let costs = app.store.cost_summary(today, week, month).await?;
    let text = format!(
        "Estimated spend\nToday: {} ({} tokens)\nThis week: {} ({} tokens)\nThis month: {} ({} tokens)\n\nPrices come from your config; anything without provider usage is not counted.",
        format_usd(costs.today_micros),
        costs.today_tokens,
        format_usd(costs.week_micros),
        costs.week_tokens,
        format_usd(costs.month_micros),
        costs.month_tokens
    );
    send_text(bot, chat_id, &text).await
}

async fn handle_history(app: &App, bot: &Bot, chat_id: i64) -> Result<()> {
    let reports = app.store.history(10).await?;
    if reports.is_empty() {
        return send_text(bot, chat_id, "No briefings yet. Use /now to make one.").await;
    }
    let mut buttons = Vec::new();
    for report in &reports {
        let label = format!(
            "{} | {} stories | ~{}",
            report.local_date,
            report.story_count,
            format_usd(report.cost_micros.max(0) as u64)
        );
        buttons.push(vec![InlineKeyboardButton::callback(
            label,
            format!("hist:{}", report.id),
        )]);
    }
    bot.send_message(ChatId(chat_id), "Recent briefings (tap to re-open):")
        .reply_markup(InlineKeyboardMarkup::new(buttons))
        .await?;
    Ok(())
}

async fn handle_callback(app: Arc<App>, bot: Bot, q: CallbackQuery) -> HandlerResult {
    let user = &q.from;
    let Some(message) = q.regular_message() else {
        bot.answer_callback_query(q.id.clone()).await?;
        return Ok(());
    };
    let chat_id = message.chat.id.0;
    let settings = app.settings().await;
    if !authorized(&settings, chat_id, user.id.0) {
        tracing::warn!(
            chat_id,
            user_id = user.id.0,
            "ignoring callback from unpaired chat"
        );
        bot.answer_callback_query(q.id.clone()).await?;
        return Ok(());
    }
    let Some(data) = q.data.as_deref() else {
        bot.answer_callback_query(q.id.clone()).await?;
        return Ok(());
    };
    if let Some(id) = data.strip_prefix("sec:") {
        let briefing = Briefing::load(&app.paths.briefing(&settings.config))?;
        if !briefing.sections.iter().any(|section| section.id == id) {
            bot.answer_callback_query(q.id.clone())
                .text("Unknown section")
                .await?;
            return Ok(());
        }
        let id = id.to_string();
        let result = app
            .change_config(|s| {
                let enabled = &mut s.config.report.enabled_sections;
                if let Some(index) = enabled.iter().position(|value| value == &id) {
                    if enabled.len() == 1 {
                        return Err(anyhow!("at least one section must stay enabled"));
                    }
                    enabled.remove(index);
                } else {
                    enabled.push(id.clone());
                }
                Ok(())
            })
            .await;
        match result {
            Ok(()) => {
                bot.answer_callback_query(q.id.clone()).await?;
                let settings = app.settings().await;
                let briefing = Briefing::load(&app.paths.briefing(&settings.config))?;
                let (text, markup) = sections_view(&briefing, &settings);
                send_markup(&bot, chat_id, &text, markup).await?;
            }
            Err(error) => {
                bot.answer_callback_query(q.id.clone())
                    .text(format!("{error}"))
                    .await?;
            }
        }
        return Ok(());
    }
    if let Some(id) = data.strip_prefix("hist:") {
        let id: i64 = id.parse().unwrap_or(0);
        let Some(report) = app.store.get_report(id).await? else {
            bot.answer_callback_query(q.id.clone())
                .text("That briefing is gone")
                .await?;
            return Ok(());
        };
        let token = settings.telegram_token()?;
        let channel = TelegramChannel::new(token, chat_id, app.store.clone())?;
        bot.answer_callback_query(q.id.clone()).await?;
        if let Err(error) = channel
            .deliver(&DeliveryRequest {
                report_id: report.id,
                markdown: report.markdown,
            })
            .await
        {
            send_text(
                &bot,
                chat_id,
                &format!("Could not re-open that briefing: {error}"),
            )
            .await?;
        }
        return Ok(());
    }
    bot.answer_callback_query(q.id.clone()).await?;
    Ok(())
}

async fn send_text(bot: &Bot, chat_id: i64, text: &str) -> Result<()> {
    crate::delivery::telegram::send_plain_chunks(bot, chat_id, text)
        .await
        .map_err(|error| anyhow!("{error}"))
}

async fn send_markup(
    bot: &Bot,
    chat_id: i64,
    text: &str,
    markup: InlineKeyboardMarkup,
) -> Result<()> {
    bot.send_message(ChatId(chat_id), text)
        .reply_markup(markup)
        .await
        .context("send sections keyboard")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Paths;

    fn settings() -> Settings {
        let dir = tempfile::tempdir().unwrap();
        let mut settings = Settings::load_with_env(Paths::for_home(dir.path()), |_| None).unwrap();
        settings.config.delivery.telegram.paired_chat_id = Some(42);
        settings.config.delivery.telegram.paired_user_id = Some(7);
        settings
    }

    #[test]
    fn parses_commands_with_bot_suffix_and_args() {
        assert_eq!(
            parse_command("/now@NewsyBot").unwrap(),
            ("now".to_string(), "".to_string())
        );
        assert_eq!(
            parse_command("/schedule 10:30 Australia/Melbourne").unwrap(),
            (
                "schedule".to_string(),
                "10:30 Australia/Melbourne".to_string()
            )
        );
        assert!(parse_command("hello").is_none());
    }

    #[test]
    fn only_the_paired_chat_and_user_are_authorised() {
        let settings = settings();
        assert!(authorized(&settings, 42, 7));
        assert!(!authorized(&settings, 42, 8));
        assert!(!authorized(&settings, 43, 7));
        let mut unpaired = settings.clone();
        unpaired.config.delivery.telegram.paired_chat_id = None;
        assert!(!authorized(&unpaired, 42, 7));
    }

    #[test]
    fn section_keyboard_has_toggle_actions() {
        let settings = settings();
        let briefing = Briefing::load(&settings.paths.briefing(&settings.config)).unwrap();
        let (text, _markup) = sections_view(&briefing, &settings);
        assert!(text.contains("Top stories"));
        assert!(text.contains("on "));
    }

    #[test]
    fn labels_reject_whitespace_and_markup() {
        assert!(valid_label("en-AU"));
        assert!(valid_label("AU"));
        assert!(!valid_label("two words"));
        assert!(!valid_label("<script>"));
    }
}
