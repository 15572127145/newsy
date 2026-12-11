use std::sync::Arc;

use anyhow::{Context, Result, anyhow, bail};
use chrono::{DateTime, Utc};
use teloxide::Bot;
use tokio::sync::{Mutex, mpsc, watch};

use crate::agent::{Agent, AgentDeps, RunRequest};
use crate::config::{Paths, Settings};
use crate::delivery;
use crate::report::Briefing;
use crate::scheduler;
use crate::store::{NewReport, Store};
use crate::util::local_date;

#[derive(Clone, Debug)]
pub enum Job {
    Report {
        trigger: String,
    },
    Followup {
        chat_id: i64,
        question: String,
        context: String,
    },
}

#[derive(Clone, Debug, Default)]
pub struct Status {
    pub next_run: Option<DateTime<Utc>>,
    pub running: bool,
    pub last_started: Option<DateTime<Utc>>,
    pub last_status: Option<String>,
    pub last_error: Option<String>,
}

pub struct App {
    pub paths: Paths,
    pub store: Store,
    settings_tx: watch::Sender<Settings>,
    jobs_tx: mpsc::Sender<Job>,
    status: Mutex<Status>,
}

impl App {
    pub fn new(paths: Paths, store: Store, settings: Settings) -> (Arc<Self>, mpsc::Receiver<Job>) {
        let (settings_tx, _) = watch::channel(settings);
        let (jobs_tx, jobs_rx) = mpsc::channel(4);
        (
            Arc::new(Self {
                paths,
                store,
                settings_tx,
                jobs_tx,
                status: Mutex::new(Status::default()),
            }),
            jobs_rx,
        )
    }

    pub fn settings_receiver(&self) -> watch::Receiver<Settings> {
        self.settings_tx.subscribe()
    }

    pub async fn settings(&self) -> Settings {
        self.settings_tx.borrow().clone()
    }

    pub fn publish_settings(&self, settings: Settings) {
        self.settings_tx.send_replace(settings);
    }

    pub async fn reload_settings(&self) -> Result<()> {
        let settings = Settings::load(self.paths.clone())?;
        settings.validate()?;
        let briefing = Briefing::load(&self.paths.briefing(&settings.config))?;
        briefing.validate_enabled(&settings.config)?;
        self.publish_settings(settings);
        Ok(())
    }

    /// Load, mutate, validate and atomically persist config, then publish it to
    /// the scheduler and worker. Secrets are never written by bot commands.
    pub async fn change_config<F>(&self, mutate: F) -> Result<()>
    where
        F: FnOnce(&mut Settings) -> Result<()>,
    {
        let mut settings = Settings::load(self.paths.clone())?;
        mutate(&mut settings)?;
        settings.validate()?;
        let briefing = Briefing::load(&self.paths.briefing(&settings.config))?;
        briefing.validate_enabled(&settings.config)?;
        settings.save_config()?;
        self.publish_settings(settings);
        Ok(())
    }

    pub fn enqueue(&self, job: Job) -> bool {
        self.jobs_tx.try_send(job).is_ok()
    }

    pub async fn set_next_run(&self, next: Option<DateTime<Utc>>) {
        self.status.lock().await.next_run = next;
    }

    pub async fn status(&self) -> Status {
        self.status.lock().await.clone()
    }

    async fn mark_started(&self, trigger: &str) {
        let mut status = self.status.lock().await;
        status.running = true;
        status.last_started = Some(Utc::now());
        status.last_status = Some(format!("running ({trigger})"));
    }

    async fn mark_finished(&self, status_text: &str, error: Option<String>) {
        let mut status = self.status.lock().await;
        status.running = false;
        status.last_status = Some(status_text.to_string());
        status.last_error = error;
    }
}

pub async fn run(settings: Settings) -> Result<()> {
    settings.validate().context("config is not valid")?;
    if settings.paired_chat().is_none() {
        bail!("no paired Telegram chat; run `newsy setup` before `newsy run`");
    }
    settings
        .telegram_token()
        .context("Telegram is required to run the service")?;
    let store = Store::open(&settings.paths.database())
        .await
        .context("open the memory database")?;
    // Fail fast on a bad model/search/briefing configuration.
    AgentDeps::build(settings.clone(), store.clone()).context("check provider configuration")?;

    let (app, jobs_rx) = App::new(settings.paths.clone(), store, settings);
    let current = app.settings().await;
    let token = current.telegram_token()?.to_string();
    let bot = Bot::new(token);

    let scheduler_task = tokio::spawn(scheduler::run(app.clone()));
    let worker_task = tokio::spawn(worker(app.clone(), bot.clone(), jobs_rx));

    tracing::info!("newsy service started");
    let result = tokio::select! {
        result = crate::bot::run(app.clone(), bot.clone()) => result,
        _ = tokio::signal::ctrl_c() => Ok(()),
        result = scheduler_task => {
            Err(anyhow!("scheduler stopped unexpectedly: {result:?}"))
        }
        result = worker_task => {
            Err(anyhow!("report worker stopped unexpectedly: {result:?}"))
        }
    };
    if let Some(chat_id) = app.settings().await.paired_chat() {
        let text =
            "Newsy is shutting down. Scheduled briefings will resume when the service restarts.";
        delivery::telegram::send_notice(&bot, chat_id, text).await;
    }
    result
}

async fn worker(app: Arc<App>, bot: Bot, mut rx: mpsc::Receiver<Job>) {
    while let Some(job) = rx.recv().await {
        match job {
            Job::Report { trigger } => {
                if let Err(error) = perform_report(&app, &bot, &trigger).await {
                    tracing::error!(error = %error, trigger = %trigger, "report run failed");
                }
            }
            Job::Followup {
                chat_id,
                question,
                context,
            } => {
                if let Err(error) = perform_followup(&app, &bot, chat_id, &question, &context).await
                {
                    tracing::error!(error = %error, "follow-up failed");
                    delivery::telegram::send_notice(
                        &bot,
                        chat_id,
                        &format!(
                            "I couldn't answer that. {}",
                            short_error(&error).unwrap_or_else(|| "Check the service logs.".into())
                        ),
                    )
                    .await;
                }
            }
        }
    }
}

async fn perform_report(app: &App, bot: &Bot, trigger: &str) -> Result<()> {
    let settings = app.settings().await;
    let now = Utc::now();
    let run_id = app.store.start_run(trigger, now).await?;
    app.mark_started(trigger).await;

    let execution = async {
        let deps = AgentDeps::build(settings.clone(), app.store.clone())?;
        let agent = Agent::new(deps);
        agent
            .report(RunRequest {
                trigger: trigger.to_string(),
                now,
            })
            .await
    }
    .await;

    let outcome = match execution {
        Ok(outcome) => outcome,
        Err(error) => {
            app.store
                .finish_run(
                    run_id,
                    "failed",
                    None,
                    Default::default(),
                    0,
                    Some(&error.to_string()),
                )
                .await
                .ok();
            app.mark_finished("failed", short_error(&error)).await;
            notify_failure(app, bot, &error.to_string()).await;
            return Err(error);
        }
    };

    let tz = settings.timezone()?;
    let report_id = app
        .store
        .save_report(
            &NewReport {
                created_at: now,
                local_date: local_date(tz, now),
                markdown: outcome.markdown.clone(),
                tokens: outcome.usage.total(),
                cost_micros: outcome.cost_micros,
            },
            &outcome.stories,
        )
        .await?;

    let delivery_result =
        delivery::deliver_settings(&settings, &app.store, report_id, &outcome.markdown).await;

    match delivery_result {
        Ok(_) => {
            app.store
                .finish_run(
                    run_id,
                    "ok",
                    Some(report_id),
                    outcome.usage,
                    outcome.cost_micros,
                    None,
                )
                .await?;
            app.mark_finished("ok", None).await;
            tracing::info!(
                report_id,
                tokens = outcome.usage.total(),
                cost_micros = outcome.cost_micros,
                tool_calls = outcome.tool_calls,
                seconds = outcome.duration_secs,
                warnings = outcome.warnings.len(),
                "briefing delivered"
            );
            Ok(())
        }
        Err(error) => {
            app.store
                .finish_run(
                    run_id,
                    "failed",
                    Some(report_id),
                    outcome.usage,
                    outcome.cost_micros,
                    Some(&error.to_string()),
                )
                .await?;
            app.mark_finished("delivery failed", short_error(&error))
                .await;
            tracing::error!(error = %error, "delivery failed");
            notify_failure(app, bot, &error.to_string()).await;
            Err(error)
        }
    }
}

async fn perform_followup(
    app: &App,
    bot: &Bot,
    chat_id: i64,
    question: &str,
    context: &str,
) -> Result<()> {
    let settings = app.settings().await;
    let run_id = app.store.start_run("followup", Utc::now()).await?;
    let result = async {
        let deps = AgentDeps::build(settings.clone(), app.store.clone())?;
        let agent = Agent::new(deps);
        agent.followup(question, context).await
    }
    .await;
    match result {
        Ok(answer) => {
            app.store
                .finish_run(run_id, "ok", None, answer.usage, answer.cost_micros, None)
                .await?;
            delivery::telegram::send_markdown(bot, chat_id, &answer.text).await?;
            Ok(())
        }
        Err(error) => {
            app.store
                .finish_run(
                    run_id,
                    "failed",
                    None,
                    Default::default(),
                    0,
                    Some(&error.to_string()),
                )
                .await?;
            Err(error)
        }
    }
}

async fn notify_failure(app: &App, bot: &Bot, error: &str) {
    if let Some(chat_id) = app.settings().await.paired_chat() {
        let detail: String = if error.trim().is_empty() {
            "check the service logs".into()
        } else {
            error.trim().chars().take(240).collect()
        };
        delivery::telegram::send_notice(
            bot,
            chat_id,
            &format!("Newsy could not deliver a briefing: {detail}"),
        )
        .await;
    }
}

fn short_error(error: &anyhow::Error) -> Option<String> {
    let text = error.to_string();
    let text = text.trim();
    if text.is_empty() {
        None
    } else {
        Some(text.chars().take(240).collect())
    }
}

pub async fn run_once(settings: Settings, dry_run: bool) -> Result<()> {
    settings.validate()?;
    if !dry_run {
        if settings.paired_chat().is_none() {
            bail!("no paired Telegram chat; run `newsy setup`, or use --dry-run");
        }
        settings.telegram_token()?;
    }
    let store = Store::open(&settings.paths.database()).await?;
    let now = Utc::now();
    let deps = AgentDeps::build(settings.clone(), store.clone())?;
    let agent = Agent::new(deps);

    if dry_run {
        let outcome = agent
            .report(RunRequest {
                trigger: "dry-run".to_string(),
                now,
            })
            .await?;
        println!("{}", outcome.markdown);
        eprintln!(
            "dry run: {} tool calls, {} tokens, ~{}, {}s, {} warning(s)",
            outcome.tool_calls,
            outcome.usage.total(),
            crate::util::format_usd(outcome.cost_micros),
            outcome.duration_secs,
            outcome.warnings.len()
        );
        for warning in &outcome.warnings {
            eprintln!("warning: {warning}");
        }
        return Ok(());
    }

    let run_id = store.start_run("manual", now).await?;
    let outcome = match agent
        .report(RunRequest {
            trigger: "manual".to_string(),
            now,
        })
        .await
    {
        Ok(outcome) => outcome,
        Err(error) => {
            store
                .finish_run(
                    run_id,
                    "failed",
                    None,
                    Default::default(),
                    0,
                    Some(&error.to_string()),
                )
                .await?;
            return Err(error);
        }
    };
    let tz = settings.timezone()?;
    let report_id = store
        .save_report(
            &NewReport {
                created_at: now,
                local_date: local_date(tz, now),
                markdown: outcome.markdown.clone(),
                tokens: outcome.usage.total(),
                cost_micros: outcome.cost_micros,
            },
            &outcome.stories,
        )
        .await?;
    match delivery::deliver_settings(&settings, &store, report_id, &outcome.markdown).await {
        Ok(_) => {
            store
                .finish_run(
                    run_id,
                    "ok",
                    Some(report_id),
                    outcome.usage,
                    outcome.cost_micros,
                    None,
                )
                .await?;
            println!(
                "delivered report {report_id}: {} stories, {} tokens, ~{}, {}s",
                outcome.stories.len(),
                outcome.usage.total(),
                crate::util::format_usd(outcome.cost_micros),
                outcome.duration_secs
            );
            for warning in &outcome.warnings {
                eprintln!("warning: {warning}");
            }
            Ok(())
        }
        Err(error) => {
            store
                .finish_run(
                    run_id,
                    "failed",
                    Some(report_id),
                    outcome.usage,
                    outcome.cost_micros,
                    Some(&error.to_string()),
                )
                .await?;
            notify_cli_failure(
                &settings,
                &format!("Newsy could not deliver a briefing: {error}"),
            )
            .await;
            Err(error)
        }
    }
}

async fn notify_cli_failure(settings: &Settings, text: &str) {
    if let (Some(chat_id), Ok(token)) = (settings.paired_chat(), settings.telegram_token()) {
        let bot = Bot::new(token);
        delivery::telegram::send_notice(&bot, chat_id, text).await;
    }
}
