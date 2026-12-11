use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use teloxide::prelude::*;

use crate::config::{Paths, Settings};
use crate::{llm, scheduler, search, service, setup};

#[derive(Debug, Parser)]
#[command(
    name = "newsy",
    version,
    about = "An agentic daily news briefing that researches, verifies and delivers itself",
    long_about = None
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Run the first-time setup wizard
    Setup {
        /// Use line prompts instead of the full-screen TUI (SSH, Docker, scripts)
        #[arg(long)]
        headless: bool,
    },
    /// Pair (or re-pair) Telegram without changing provider settings
    Pair,
    /// Run the Telegram bot and the daily scheduler
    Run,
    /// Generate and deliver one briefing now
    RunOnce {
        /// Print the report instead of delivering it and do not write memory
        #[arg(long)]
        dry_run: bool,
    },
    /// Inspect or validate configuration
    Config {
        #[command(subcommand)]
        command: ConfigCommand,
    },
}

#[derive(Debug, Subcommand)]
pub enum ConfigCommand {
    /// Validate config, secrets and (unless --offline) live provider access
    Check {
        /// Only validate files and structure; no network calls
        #[arg(long)]
        offline: bool,
    },
}

pub async fn run() -> Result<()> {
    let cli = Cli::parse();
    let paths = Paths::discover()?;
    match cli.command {
        Command::Setup { headless } => {
            if headless {
                setup::run_headless(paths).await
            } else {
                setup::run_setup(paths).await
            }
        }
        Command::Pair => crate::pair::run_cli(paths).await,
        Command::Run => {
            let settings = Settings::load(paths)?;
            settings.validate()?;
            service::run(settings).await
        }
        Command::RunOnce { dry_run } => {
            let settings = Settings::load(paths)?;
            service::run_once(settings, dry_run).await
        }
        Command::Config { command } => match command {
            ConfigCommand::Check { offline } => check(paths, offline).await,
        },
    }
}

async fn check(paths: Paths, offline: bool) -> Result<()> {
    println!("Newsy configuration");
    println!("  home:    {}", paths.home.display());
    println!("  config:  {}", paths.config().display());
    println!("  secrets: {}", paths.secrets().display());
    println!("  database: {}", paths.database().display());
    let settings = Settings::load(paths)?;
    settings.validate().context("config validation failed")?;
    println!("[ok] config parses and validates");
    println!(
        "[ok] model: {} via {} ({})",
        settings.config.llm.model, settings.config.llm.provider, settings.config.llm.base_url
    );
    println!(
        "[ok] schedule: {} {}",
        settings.config.schedule.send_time, settings.config.schedule.timezone
    );
    let briefing = crate::report::Briefing::load(&settings.paths.briefing(&settings.config))?;
    briefing.validate_enabled(&settings.config)?;
    println!(
        "[ok] briefing: {} sections enabled",
        briefing.enabled(&settings.config).len()
    );
    let mut failed = settings.llm_key().is_err() || settings.telegram_token().is_err();
    if settings.llm_key().is_ok() {
        println!("[ok] LLM API key is present");
    } else {
        println!("[fail] LLM API key is missing (run `newsy setup` or set NEWSY_LLM_API_KEY)");
    }
    if settings.telegram_token().is_ok() {
        println!("[ok] Telegram bot token is present");
    } else {
        println!("[fail] Telegram bot token is missing (run `newsy setup`)");
    }
    if let Some(chat_id) = settings.paired_chat() {
        println!("[ok] Telegram paired chat: {chat_id}");
    } else {
        println!("[warn] Telegram is not paired; `newsy run` and deliveries need `newsy setup`");
    }
    if settings.config.delivery.webhook.enabled {
        if settings.secrets.webhook.url.is_some() {
            println!("[ok] webhook delivery is configured");
        } else {
            failed = true;
            println!("[fail] webhook delivery is enabled but NEWSY_WEBHOOK_URL is unset");
        }
    }

    if offline {
        println!("offline mode: skipped live provider checks");
        if failed {
            bail!("one or more configuration checks failed");
        }
        println!("all checks passed");
        return Ok(());
    }

    match llm::build(&settings) {
        Ok(provider) => match provider.check().await {
            Ok(info) => {
                if info.supports_tools {
                    println!("[ok] LLM connection and tool calling work ({})", info.model);
                } else {
                    println!(
                        "[warn] LLM connection works but no tool call was observed; Newsy needs tool calling"
                    );
                }
            }
            Err(error) => {
                failed = true;
                println!("[fail] LLM check: {error}");
            }
        },
        Err(error) => {
            failed = true;
            println!("[fail] LLM configuration: {error}");
        }
    }

    match search::build(&settings) {
        Ok(provider) => match provider.check().await {
            Ok(()) => println!("[ok] search provider is reachable ({})", provider.name()),
            Err(error) => {
                failed = true;
                println!("[fail] search check: {error}");
            }
        },
        Err(error) => {
            failed = true;
            println!("[fail] search configuration: {error}");
        }
    }

    if let Ok(token) = settings.telegram_token() {
        match Bot::new(token).get_me().await {
            Ok(me) => println!("[ok] Telegram bot @{} is reachable", me.username()),
            Err(error) => {
                failed = true;
                println!("[fail] Telegram check: {error}");
            }
        }
    }

    if let Some(next) = scheduler::next_slot(
        chrono::Utc::now(),
        settings.timezone()?,
        settings.send_time()?.0,
        settings.send_time()?.1,
    ) {
        println!(
            "[ok] next scheduled run: {}",
            next.with_timezone(&settings.timezone()?)
                .format("%a %-d %b %Y %H:%M %Z")
        );
    }

    if failed {
        bail!("one or more configuration checks failed");
    }
    println!("all checks passed");
    Ok(())
}
