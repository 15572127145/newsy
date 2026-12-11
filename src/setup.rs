use std::io::{self, IsTerminal, Stdout, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use crossterm::event::{self, Event, KeyCode, KeyEventKind};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use ratatui::layout::{Constraint, Layout};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Paragraph, Wrap};
use serde_json::json;

use crate::config::{Paths, ProviderKind, Settings};
use crate::pair;
use crate::report::Briefing;
use crate::util::{pairing_code, parse_send_time, parse_timezone};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    Provider,
    Model,
    BaseUrl,
    ApiKey,
    Region,
    Language,
    Interests,
    Avoid,
    Length,
    Tone,
    Sections,
    Schedule,
    Search,
    Telegram,
    Pairing,
    Review,
}

impl Step {
    fn number(self) -> usize {
        match self {
            Step::Provider => 1,
            Step::Model => 2,
            Step::BaseUrl => 3,
            Step::ApiKey => 4,
            Step::Region => 5,
            Step::Language => 6,
            Step::Interests => 7,
            Step::Avoid => 8,
            Step::Length => 9,
            Step::Tone => 10,
            Step::Sections => 11,
            Step::Schedule => 12,
            Step::Search => 13,
            Step::Telegram => 14,
            Step::Pairing => 15,
            Step::Review => 16,
        }
    }

    fn next(self) -> Step {
        match self {
            Step::Provider => Step::Model,
            Step::Model => Step::BaseUrl,
            Step::BaseUrl => Step::ApiKey,
            Step::ApiKey => Step::Region,
            Step::Region => Step::Language,
            Step::Language => Step::Interests,
            Step::Interests => Step::Avoid,
            Step::Avoid => Step::Length,
            Step::Length => Step::Tone,
            Step::Tone => Step::Sections,
            Step::Sections => Step::Schedule,
            Step::Schedule => Step::Search,
            Step::Search => Step::Telegram,
            Step::Telegram => Step::Pairing,
            Step::Pairing => Step::Review,
            Step::Review => Step::Review,
        }
    }

    fn previous(self) -> Step {
        match self {
            Step::Provider => Step::Provider,
            Step::Model => Step::Provider,
            Step::BaseUrl => Step::Model,
            Step::ApiKey => Step::BaseUrl,
            Step::Region => Step::ApiKey,
            Step::Language => Step::Region,
            Step::Interests => Step::Language,
            Step::Avoid => Step::Interests,
            Step::Length => Step::Avoid,
            Step::Tone => Step::Length,
            Step::Sections => Step::Tone,
            Step::Schedule => Step::Sections,
            Step::Search => Step::Schedule,
            Step::Telegram => Step::Search,
            Step::Pairing => Step::Telegram,
            Step::Review => Step::Pairing,
        }
    }
}

struct SectionChoice {
    id: String,
    title: String,
}

const TOPICS: &[&str] = &[
    "Politics and government",
    "Local and community",
    "World affairs",
    "Business and markets",
    "Technology and AI",
    "Science and health",
    "Climate and environment",
    "Energy and resources",
    "Security and defence",
    "Sport",
    "Culture and arts",
    "Media and internet",
];

const LENGTH_OPTIONS: &[(&str, &str)] = &[
    ("short", "Short: under 600 words, 1-2 sentences per story"),
    (
        "standard",
        "Standard: about 900 words, 2-3 sentences per story",
    ),
    ("deep", "Deep: 1200-1500 words, more context and analysis"),
];

const TONE_OPTIONS: &[(&str, &str)] = &[
    ("neutral", "Neutral: factual, no adjectives or opinion"),
    (
        "analytical",
        "Analytical: explain why it matters and what is uncertain",
    ),
    (
        "conversational",
        "Conversational: plain wording, short sentences",
    ),
];

struct Preset {
    label: &'static str,
    provider: &'static str,
    base_url: &'static str,
    model: &'static str,
    hint: &'static str,
}

const PRESETS: &[Preset] = &[
    Preset {
        label: "DeepSeek (recommended)",
        provider: "openai_compatible",
        base_url: "https://api.deepseek.com",
        model: "deepseek-flash",
        hint: "DeepSeek API key",
    },
    Preset {
        label: "OpenAI",
        provider: "openai_compatible",
        base_url: "https://api.openai.com/v1",
        model: "gpt-4.1-mini",
        hint: "OpenAI API key",
    },
    Preset {
        label: "Anthropic",
        provider: "anthropic",
        base_url: "https://api.anthropic.com",
        model: "claude-sonnet-4-5",
        hint: "Anthropic API key",
    },
    Preset {
        label: "Google Gemini",
        provider: "gemini",
        base_url: "https://generativelanguage.googleapis.com",
        model: "gemini-2.5-flash",
        hint: "Google AI Studio key",
    },
    Preset {
        label: "OpenRouter",
        provider: "openai_compatible",
        base_url: "https://openrouter.ai/api/v1",
        model: "deepseek/deepseek-chat",
        hint: "OpenRouter API key",
    },
    Preset {
        label: "Ollama (local)",
        provider: "openai_compatible",
        base_url: "http://localhost:11434/v1",
        model: "llama3.1",
        hint: "any value; Ollama ignores the key",
    },
    Preset {
        label: "Custom OpenAI-compatible",
        provider: "openai_compatible",
        base_url: "",
        model: "",
        hint: "provider API key",
    },
];

const SEARCH_LABELS: &[(&str, &str)] = &[
    ("rss", "Publisher feeds (free, no key)"),
    ("gdelt", "GDELT news index (free, no key, broader)"),
    ("rss+gdelt", "Publisher feeds + GDELT"),
];

#[derive(Clone, Debug)]
struct Check {
    name: String,
    ok: bool,
    detail: String,
}

enum PairMsg {
    Paired {
        chat_id: i64,
        user_id: i64,
        username: String,
    },
    Failed(String),
}

struct Wizard {
    step: Step,
    preset_idx: usize,
    search_idx: usize,
    model: String,
    base_url: String,
    api_key: String,
    region: String,
    language: String,
    interests: Vec<String>,
    topic_cursor: usize,
    avoid: String,
    length_idx: usize,
    tone_idx: usize,
    sections: Vec<SectionChoice>,
    enabled_sections: Vec<String>,
    section_cursor: usize,
    schedule: String,
    telegram_token: String,
    paired_chat_id: Option<i64>,
    paired_user_id: Option<i64>,
    paired_label: Option<String>,
    form_error: Option<String>,
    checks: Vec<Check>,
    checking: bool,
    checks_rx: Option<Receiver<Vec<Check>>>,
    pairing_code: String,
    pairing_status: String,
    pairing_rx: Option<Receiver<PairMsg>>,
    pairing_cancel: Option<Arc<AtomicBool>>,
    saved: Option<Settings>,
}

pub async fn run_setup(paths: Paths) -> Result<()> {
    if !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
        bail!(
            "`newsy setup` needs an interactive terminal. \
Inside Docker run it with a TTY: docker compose run --rm newsy setup"
        );
    }
    tokio::task::spawn_blocking(move || setup_blocking(paths))
        .await
        .context("setup task panicked")??;
    Ok(())
}

/// Non-TUI setup for SSH, Docker and headless hosts. It asks for the provider
/// kind, endpoint, model and keys, tests them, pairs Telegram with a one-time
/// code, and writes the same files as the TUI.
pub async fn run_headless(paths: Paths) -> Result<()> {
    tokio::task::spawn_blocking(move || headless_blocking(paths))
        .await
        .context("headless setup task panicked")?
}

fn headless_blocking(paths: Paths) -> Result<()> {
    let interactive = io::stdin().is_terminal();
    let mut settings = Settings::load(paths)?;
    let briefing = Briefing::load(&settings.paths.briefing(&settings.config))?;
    println!("Newsy headless setup");
    println!("Data directory: {}\n", settings.paths.home.display());
    if !interactive {
        println!("No terminal on stdin: using current values and environment overrides.");
    }

    let current_kind = settings.config.llm.kind();
    let kind_index = choose(
        "Model provider",
        &[
            "OpenAI-compatible (DeepSeek, OpenAI, OpenRouter, Ollama, gateway)",
            "Anthropic",
            "Gemini",
        ],
        match current_kind {
            ProviderKind::OpenAiCompatible => 0,
            ProviderKind::Anthropic => 1,
            ProviderKind::Gemini => 2,
        },
        interactive,
    )?;
    let kind = match kind_index {
        1 => ProviderKind::Anthropic,
        2 => ProviderKind::Gemini,
        _ => ProviderKind::OpenAiCompatible,
    };
    let (preset_base, preset_model) = provider_preset(kind);
    let current_base = settings.config.llm.base_url.trim();
    let env_base = std::env::var("NEWSY_LLM_BASE_URL")
        .ok()
        .filter(|value| !value.trim().is_empty());
    let env_model = std::env::var("NEWSY_LLM_MODEL")
        .ok()
        .filter(|value| !value.trim().is_empty());
    let same_kind = current_kind == kind
        && match kind {
            ProviderKind::OpenAiCompatible => !current_base.is_empty(),
            ProviderKind::Anthropic => current_base.contains("anthropic.com"),
            ProviderKind::Gemini => current_base.contains("googleapis.com"),
        };
    let base_default = env_base.unwrap_or_else(|| {
        if same_kind && !current_base.is_empty() {
            settings.config.llm.base_url.clone()
        } else {
            preset_base.to_string()
        }
    });
    let base_url = prompt("API base URL", &base_default, interactive)?;
    let model_default = env_model.unwrap_or_else(|| {
        if same_kind && !settings.config.llm.model.trim().is_empty() {
            settings.config.llm.model.clone()
        } else {
            preset_model.to_string()
        }
    });
    let model = prompt("Model", &model_default, interactive)?;
    let key_hint = if settings.llm_key().is_ok() {
        "leave blank to keep the existing key"
    } else {
        "required"
    };
    let api_key = prompt_secret(&format!("API key ({key_hint})"), interactive)?;
    if !api_key.trim().is_empty() {
        settings.secrets.llm.api_key = Some(api_key.trim().to_string());
    }
    settings.config.llm.provider = kind.as_str().to_string();
    settings.config.llm.base_url = base_url.trim().trim_end_matches('/').to_string();
    settings.config.llm.model = model.trim().to_string();
    settings.config.llm.thinking = if settings.config.llm.base_url.contains("deepseek.com") {
        Some("disabled".to_string())
    } else {
        None
    };

    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(25))
        .build()
        .context("create HTTP client")?;
    let key = settings
        .llm_key()
        .context("an API key is required; set NEWSY_LLM_API_KEY or run with a terminal")?
        .to_string();
    let llm_check = check_llm(
        &client,
        kind.as_str(),
        &settings.config.llm.base_url,
        &settings.config.llm.model,
        &key,
    );
    print_check(&llm_check);
    if !llm_check.ok && !confirm("LLM check failed. Continue anyway?", false, interactive)? {
        bail!("setup stopped at the LLM check");
    }

    let region = prompt(
        "Region (AU, Melbourne, Global)",
        &settings.config.region,
        interactive,
    )?;
    settings.config.region = region.trim().to_string();
    let language = prompt(
        "Output language (en-AU, en, fr)",
        &settings.config.language,
        interactive,
    )?;
    settings.config.language = language.trim().to_string();

    let interests_default = settings.config.interests.join(", ");
    let interests = prompt(
        "Topics you care about, comma-separated (blank for general news)",
        &interests_default,
        interactive,
    )?;
    settings.config.interests = split_list(&interests);
    check_list(&settings.config.interests)?;
    let avoid_default = settings.config.avoid.join(", ");
    let avoid = prompt(
        "Topics to skip, comma-separated (blank for none)",
        &avoid_default,
        interactive,
    )?;
    settings.config.avoid = split_list(&avoid);
    check_list(&settings.config.avoid)?;

    let length_default = LENGTH_OPTIONS
        .iter()
        .position(|(id, _)| *id == settings.config.report.length)
        .unwrap_or(1);
    let length_index = choose(
        "Briefing length",
        &LENGTH_OPTIONS
            .iter()
            .map(|(_, label)| *label)
            .collect::<Vec<_>>(),
        length_default,
        interactive,
    )?;
    settings.config.report.length = LENGTH_OPTIONS[length_index].0.to_string();
    let tone_default = TONE_OPTIONS
        .iter()
        .position(|(id, _)| *id == settings.config.report.tone)
        .unwrap_or(1);
    let tone_index = choose(
        "Tone",
        &TONE_OPTIONS
            .iter()
            .map(|(_, label)| *label)
            .collect::<Vec<_>>(),
        tone_default,
        interactive,
    )?;
    settings.config.report.tone = TONE_OPTIONS[tone_index].0.to_string();

    println!("Sections:");
    for section in &briefing.sections {
        println!("  {} = {}", section.id, section.title);
    }
    let sections_default = settings.config.report.enabled_sections.join(", ");
    let sections = prompt(
        "Sections to enable, comma-separated ids (or 'all')",
        &sections_default,
        interactive,
    )?;
    let chosen = if sections.trim().eq_ignore_ascii_case("all") {
        briefing
            .sections
            .iter()
            .map(|section| section.id.clone())
            .collect::<Vec<_>>()
    } else {
        split_list(&sections)
    };
    if chosen.is_empty() {
        bail!("at least one section must be enabled");
    }
    for id in &chosen {
        if !briefing.sections.iter().any(|section| &section.id == id) {
            bail!("unknown section id: {id}");
        }
    }
    settings.config.report.enabled_sections = chosen;

    let schedule_default = format!(
        "{} {}",
        settings.config.schedule.send_time, settings.config.schedule.timezone
    );
    let schedule = prompt(
        "Send time and timezone (HH:MM Area/City)",
        &schedule_default,
        interactive,
    )?;
    let schedule = normalize_schedule(&schedule)?;
    let mut parts = schedule.split_whitespace();
    if let (Some(time), Some(timezone)) = (parts.next(), parts.next()) {
        settings.config.schedule.send_time = time.to_string();
        settings.config.schedule.timezone = timezone.to_string();
    }

    let search_index = choose(
        "Search provider",
        &[
            "Publisher RSS/Atom feeds (free)",
            "GDELT (free, broader, sometimes rate-limited)",
            "RSS feeds + GDELT",
        ],
        match settings
            .config
            .search
            .provider
            .to_ascii_lowercase()
            .as_str()
        {
            "gdelt" => 1,
            "rss+gdelt" | "both" => 2,
            _ => 0,
        },
        interactive,
    )?;
    settings.config.search.provider = match search_index {
        1 => "gdelt",
        2 => "rss+gdelt",
        _ => "rss",
    }
    .to_string();
    let search_check = check_search(
        &client,
        &settings.config.search.provider,
        &settings.config.search.feeds,
    );
    print_check(&search_check);
    if !search_check.ok && !confirm("Search check failed. Continue anyway?", false, interactive)? {
        bail!("setup stopped at the search check");
    }

    let old_token = settings.secrets.telegram.bot_token.clone();
    let token_hint = if old_token.is_some() {
        "leave blank to keep the existing token"
    } else {
        "required"
    };
    let token = prompt_secret(&format!("Telegram bot token ({token_hint})"), interactive)?;
    if !token.trim().is_empty() {
        settings.secrets.telegram.bot_token = Some(token.trim().to_string());
    }
    let token = settings
        .telegram_token()
        .context("a Telegram bot token is required")?
        .to_string();
    let telegram_check = check_telegram(&client, &token);
    print_check(&telegram_check);
    if !telegram_check.ok {
        bail!("setup stopped at the Telegram check");
    }

    let token_changed = settings.secrets.telegram.bot_token != old_token;
    let keep_pairing = settings.paired_chat().is_some()
        && !token_changed
        && confirm("Keep the existing Telegram pairing?", true, interactive)?;
    let mut newly_paired = false;
    if !keep_pairing {
        let code = pairing_code();
        println!(
            "
Send this code to your Newsy bot in a private chat:

    {code}
"
        );
        println!("Waiting up to 10 minutes...");
        let outcome = pair::wait_for_pair(
            &token,
            &code,
            Duration::from_secs(600),
            &AtomicBool::new(false),
        )?;
        pair::apply_pairing(&mut settings, &outcome);
        println!("Paired {} (chat {}).", outcome.username, outcome.chat_id);
        newly_paired = true;
    }

    settings.validate()?;
    briefing.validate_enabled(&settings.config)?;
    settings.save_config()?;
    settings.save_secrets()?;
    if newly_paired
        && let Some(chat_id) = settings.paired_chat()
        && let Err(error) = pair::send_confirmation(&settings, chat_id)
    {
        eprintln!("warning: {error}");
    }
    println!(
        "
Saved configuration to {}",
        settings.paths.config().display()
    );
    println!(
        "Secrets are in {} (mode 0600).",
        settings.paths.secrets().display()
    );
    println!("Next: `newsy config check`, then `newsy run`.");
    Ok(())
}

fn provider_preset(kind: ProviderKind) -> (&'static str, &'static str) {
    match kind {
        ProviderKind::OpenAiCompatible => ("https://api.deepseek.com", "deepseek-flash"),
        ProviderKind::Anthropic => ("https://api.anthropic.com", "claude-sonnet-4-5"),
        ProviderKind::Gemini => (
            "https://generativelanguage.googleapis.com",
            "gemini-2.5-flash",
        ),
    }
}

fn print_check(check: &Check) {
    let status = if check.ok { "PASS" } else { "FAIL" };
    println!("[{status}] {}: {}", check.name, check.detail);
}

fn prompt(label: &str, default: &str, interactive: bool) -> Result<String> {
    if !interactive {
        return Ok(default.to_string());
    }
    let shown = if default.is_empty() {
        "required".to_string()
    } else {
        default.to_string()
    };
    print!("{label} [{shown}]: ");
    io::stdout().flush()?;
    let mut line = String::new();
    io::stdin().read_line(&mut line)?;
    let value = line.trim();
    Ok(if value.is_empty() {
        default.to_string()
    } else {
        value.to_string()
    })
}

fn prompt_secret(label: &str, interactive: bool) -> Result<String> {
    if !interactive {
        return Ok(String::new());
    }
    let value = rpassword::prompt_password(format!("{label}: "))?;
    Ok(value.trim().to_string())
}

fn confirm(label: &str, default: bool, interactive: bool) -> Result<bool> {
    if !interactive {
        return Ok(default);
    }
    let hint = if default { "Y/n" } else { "y/N" };
    loop {
        print!("{label} [{hint}]: ");
        io::stdout().flush()?;
        let mut line = String::new();
        io::stdin().read_line(&mut line)?;
        match line.trim().to_ascii_lowercase().as_str() {
            "" => return Ok(default),
            "y" | "yes" => return Ok(true),
            "n" | "no" => return Ok(false),
            _ => continue,
        }
    }
}

fn choose(label: &str, options: &[&str], default: usize, interactive: bool) -> Result<usize> {
    if !interactive {
        return Ok(default);
    }
    println!("{label}:");
    for (index, option) in options.iter().enumerate() {
        println!("  {}) {}", index + 1, option);
    }
    loop {
        print!("Choose [{}]: ", default + 1);
        io::stdout().flush()?;
        let mut line = String::new();
        io::stdin().read_line(&mut line)?;
        let value = line.trim();
        if value.is_empty() {
            return Ok(default);
        }
        if let Ok(index) = value.parse::<usize>()
            && index >= 1
            && index <= options.len()
        {
            return Ok(index - 1);
        }
        println!("Enter a number between 1 and {}.", options.len());
    }
}

fn setup_blocking(paths: Paths) -> Result<()> {
    let settings = Settings::load(paths.clone())?;
    let preset_idx = PRESETS
        .iter()
        .position(|preset| {
            preset.provider == settings.config.llm.provider
                && preset.base_url == settings.config.llm.base_url
        })
        .unwrap_or(PRESETS.len() - 1);
    let search_idx = SEARCH_LABELS
        .iter()
        .position(|(id, _)| *id == settings.config.search.provider)
        .unwrap_or(0);
    let briefing = Briefing::load(&paths.briefing(&settings.config))?;
    let length_idx = LENGTH_OPTIONS
        .iter()
        .position(|(id, _)| *id == settings.config.report.length)
        .unwrap_or(1);
    let tone_idx = TONE_OPTIONS
        .iter()
        .position(|(id, _)| *id == settings.config.report.tone)
        .unwrap_or(1);
    let mut wizard = Wizard {
        step: Step::Provider,
        preset_idx,
        search_idx,
        model: settings.config.llm.model.clone(),
        base_url: settings.config.llm.base_url.clone(),
        api_key: settings.secrets.llm.api_key.clone().unwrap_or_default(),
        region: settings.config.region.clone(),
        language: settings.config.language.clone(),
        interests: settings.config.interests.clone(),
        topic_cursor: 0,
        avoid: settings.config.avoid.join(", "),
        length_idx,
        tone_idx,
        sections: briefing
            .sections
            .iter()
            .map(|section| SectionChoice {
                id: section.id.clone(),
                title: section.title.clone(),
            })
            .collect(),
        enabled_sections: settings.config.report.enabled_sections.clone(),
        section_cursor: 0,
        schedule: format!(
            "{} {}",
            settings.config.schedule.send_time, settings.config.schedule.timezone
        ),
        telegram_token: settings
            .secrets
            .telegram
            .bot_token
            .clone()
            .unwrap_or_default(),
        paired_chat_id: settings.config.delivery.telegram.paired_chat_id,
        paired_user_id: settings.config.delivery.telegram.paired_user_id,
        paired_label: None,
        form_error: None,
        checks: Vec::new(),
        checking: false,
        checks_rx: None,
        pairing_code: String::new(),
        pairing_status: String::new(),
        pairing_rx: None,
        pairing_cancel: None,
        saved: None,
    };

    let mut terminal = init_terminal()?;
    let result = event_loop(&mut terminal, &mut wizard, &settings);
    restore_terminal(&mut terminal);
    result?;

    let Some(new_settings) = wizard.saved.take() else {
        return Ok(());
    };
    new_settings.save_config()?;
    new_settings.save_secrets()?;
    Briefing::load(&new_settings.paths.briefing(&new_settings.config))?;

    // Confirm pairing only after the token and pair have been written.
    if let Some(chat_id) = new_settings.config.delivery.telegram.paired_chat_id
        && let Some(token) = new_settings.secrets.telegram.bot_token.as_deref()
    {
        let client = reqwest::blocking::Client::builder()
            .timeout(Duration::from_secs(15))
            .build()?;
        let _ = client
            .post(format!("https://api.telegram.org/bot{token}/sendMessage"))
            .json(&json!({
                "chat_id": chat_id,
                "text": format!(
                    "Newsy is paired. Your first briefing is scheduled for {} ({}). Send /help for commands.",
                    new_settings.config.schedule.send_time,
                    new_settings.config.schedule.timezone
                )
            }))
            .send();
    }
    println!(
        "\nSaved Newsy configuration to {}",
        new_settings.paths.config().display()
    );
    println!(
        "Secrets are in {} (mode 0600 on unix).",
        new_settings.paths.secrets().display()
    );
    println!("Next: `newsy config check`, then `newsy run`.");
    Ok(())
}

fn init_terminal() -> Result<Terminal<CrosstermBackend<Stdout>>> {
    enable_raw_mode()?;
    let mut stdout = std::io::stdout();
    execute!(stdout, EnterAlternateScreen)?;
    let terminal = match Terminal::new(CrosstermBackend::new(stdout)) {
        Ok(terminal) => terminal,
        Err(error) => {
            restore_screen();
            return Err(error).context("initialise the terminal");
        }
    };
    Ok(terminal)
}

fn restore_screen() {
    let _ = disable_raw_mode();
    let mut stdout = std::io::stdout();
    let _ = execute!(stdout, LeaveAlternateScreen);
}

fn restore_terminal(terminal: &mut Terminal<CrosstermBackend<Stdout>>) {
    let _ = disable_raw_mode();
    let _ = execute!(terminal.backend_mut(), LeaveAlternateScreen);
    let _ = terminal.show_cursor();
}

fn event_loop(
    terminal: &mut Terminal<CrosstermBackend<Stdout>>,
    wizard: &mut Wizard,
    base: &Settings,
) -> Result<()> {
    loop {
        terminal.draw(|frame| draw(frame, wizard, base))?;
        receive_pairing(wizard, base);
        receive_checks(wizard);
        if wizard.saved.is_some() {
            return Ok(());
        }
        if !event::poll(Duration::from_millis(150))? {
            continue;
        }
        let Event::Key(key) = event::read()? else {
            continue;
        };
        if key.kind != KeyEventKind::Press {
            continue;
        }
        if key.code == KeyCode::Char('c')
            && key
                .modifiers
                .contains(crossterm::event::KeyModifiers::CONTROL)
        {
            cancel_pairing(wizard);
            return Ok(());
        }
        match wizard.step {
            Step::Provider | Step::Search | Step::Length | Step::Tone => {
                handle_single_list(wizard, key.code)?
            }
            Step::Interests | Step::Sections => handle_multi_list(wizard, key.code)?,
            Step::Review => handle_review_key(wizard, key.code, base)?,
            Step::Pairing => handle_pairing_key(wizard, key.code, base)?,
            _ => handle_text_key(wizard, key.code)?,
        }
    }
}

fn handle_single_list(wizard: &mut Wizard, code: KeyCode) -> Result<()> {
    let (length, index) = match wizard.step {
        Step::Provider => (PRESETS.len(), &mut wizard.preset_idx),
        Step::Length => (LENGTH_OPTIONS.len(), &mut wizard.length_idx),
        Step::Tone => (TONE_OPTIONS.len(), &mut wizard.tone_idx),
        _ => (SEARCH_LABELS.len(), &mut wizard.search_idx),
    };
    let is_provider = wizard.step == Step::Provider;
    match code {
        KeyCode::Up | KeyCode::Char('k') => *index = index.saturating_sub(1),
        KeyCode::Down | KeyCode::Char('j') => *index = (*index + 1).min(length - 1),
        KeyCode::Enter => {
            if is_provider {
                let preset = &PRESETS[wizard.preset_idx];
                wizard.model = preset.model.to_string();
                wizard.base_url = preset.base_url.to_string();
            }
            wizard.form_error = None;
            wizard.step = wizard.step.next();
        }
        KeyCode::Esc => {
            if wizard.step == Step::Provider {
                cancel_pairing(wizard);
                return Ok(());
            }
            wizard.step = wizard.step.previous();
        }
        _ => {}
    }
    Ok(())
}

fn handle_multi_list(wizard: &mut Wizard, code: KeyCode) -> Result<()> {
    let topics = wizard.step == Step::Interests;
    let length = if topics {
        TOPICS.len()
    } else {
        wizard.sections.len()
    };
    if length == 0 {
        wizard.form_error = Some("No sections are defined in briefing.toml".into());
        return Ok(());
    }
    let cursor = if topics {
        &mut wizard.topic_cursor
    } else {
        &mut wizard.section_cursor
    };
    match code {
        KeyCode::Up | KeyCode::Char('k') => *cursor = cursor.saturating_sub(1),
        KeyCode::Down | KeyCode::Char('j') => *cursor = (*cursor + 1).min(length - 1),
        KeyCode::Char(' ') => {
            if topics {
                let label = TOPICS[*cursor].to_string();
                if let Some(index) = wizard.interests.iter().position(|item| item == &label) {
                    wizard.interests.remove(index);
                } else {
                    wizard.interests.push(label);
                }
            } else {
                let id = wizard.sections[*cursor].id.clone();
                if let Some(index) = wizard.enabled_sections.iter().position(|item| item == &id) {
                    wizard.enabled_sections.remove(index);
                } else {
                    wizard.enabled_sections.push(id);
                }
            }
            wizard.form_error = None;
        }
        KeyCode::Enter => {
            if !topics && wizard.enabled_sections.is_empty() {
                wizard.form_error = Some("Keep at least one section enabled".into());
            } else {
                wizard.form_error = None;
                wizard.step = wizard.step.next();
            }
        }
        KeyCode::Esc => wizard.step = wizard.step.previous(),
        _ => {}
    }
    Ok(())
}

fn handle_text_key(wizard: &mut Wizard, code: KeyCode) -> Result<()> {
    match code {
        KeyCode::Char(ch) => match wizard.step {
            Step::Model => wizard.model.push(ch),
            Step::BaseUrl => wizard.base_url.push(ch),
            Step::ApiKey => wizard.api_key.push(ch),
            Step::Region => wizard.region.push(ch),
            Step::Language => wizard.language.push(ch),
            Step::Avoid => wizard.avoid.push(ch),
            Step::Schedule => wizard.schedule.push(ch),
            Step::Telegram => wizard.telegram_token.push(ch),
            _ => {}
        },
        KeyCode::Backspace => match wizard.step {
            Step::Model => {
                wizard.model.pop();
            }
            Step::BaseUrl => {
                wizard.base_url.pop();
            }
            Step::ApiKey => {
                wizard.api_key.pop();
            }
            Step::Region => {
                wizard.region.pop();
            }
            Step::Language => {
                wizard.language.pop();
            }
            Step::Avoid => {
                wizard.avoid.pop();
            }
            Step::Schedule => {
                wizard.schedule.pop();
            }
            Step::Telegram => {
                wizard.telegram_token.pop();
            }
            _ => {}
        },
        KeyCode::Enter => {
            wizard.form_error = None;
            let error = match wizard.step {
                Step::Model if wizard.model.trim().is_empty() => {
                    Some("Model cannot be empty".to_string())
                }
                Step::BaseUrl
                    if !wizard.base_url.starts_with("http://")
                        && !wizard.base_url.starts_with("https://") =>
                {
                    Some("Base URL must start with http:// or https://".to_string())
                }
                Step::ApiKey if wizard.api_key.trim().is_empty() => Some(
                    "Enter an API key (it is stored in secrets.toml, never Telegram)".to_string(),
                ),
                Step::Region if !valid_region(&wizard.region) => {
                    Some("Region must be a short label such as AU, Melbourne or Global".to_string())
                }
                Step::Language if !valid_language(&wizard.language) => {
                    Some("Language must be a tag such as en-AU, fr or es-ES".to_string())
                }
                Step::Avoid => match check_list(&split_list(&wizard.avoid)) {
                    Ok(()) => None,
                    Err(error) => Some(error.to_string()),
                },
                Step::Schedule => match normalize_schedule(&wizard.schedule) {
                    Ok(value) => {
                        wizard.schedule = value;
                        None
                    }
                    Err(error) => Some(error.to_string()),
                },
                Step::Telegram if wizard.telegram_token.trim().is_empty() => {
                    Some("Enter the bot token from @BotFather".to_string())
                }
                _ => None,
            };
            if let Some(error) = error {
                wizard.form_error = Some(error);
            } else {
                wizard.model = wizard.model.trim().to_string();
                wizard.base_url = wizard.base_url.trim().trim_end_matches('/').to_string();
                wizard.api_key = wizard.api_key.trim().to_string();
                wizard.region = wizard.region.trim().to_string();
                wizard.language = wizard.language.trim().to_string();
                wizard.avoid = wizard.avoid.trim().to_string();
                wizard.schedule = wizard.schedule.trim().to_string();
                wizard.telegram_token = wizard.telegram_token.trim().to_string();
                wizard.step = wizard.step.next();
                if wizard.step == Step::Pairing && wizard.pairing_rx.is_none() {
                    start_pairing(wizard)?;
                }
            }
        }
        KeyCode::Esc => {
            if wizard.step == Step::Provider {
                cancel_pairing(wizard);
                return Ok(());
            }
            wizard.step = wizard.step.previous();
        }
        _ => {}
    }
    Ok(())
}

fn handle_pairing_key(wizard: &mut Wizard, code: KeyCode, base: &Settings) -> Result<()> {
    match code {
        KeyCode::Enter => {
            start_pairing(wizard)?;
        }
        KeyCode::Char('s') => {
            cancel_pairing(wizard);
            enter_review(wizard, base)?;
        }
        KeyCode::Esc => {
            cancel_pairing(wizard);
            wizard.step = Step::Telegram;
        }
        _ => {}
    }
    Ok(())
}

fn handle_review_key(wizard: &mut Wizard, code: KeyCode, base: &Settings) -> Result<()> {
    match code {
        KeyCode::Char('s') => match build_settings(wizard, base) {
            Ok(settings) => wizard.saved = Some(settings),
            Err(error) => wizard.form_error = Some(error.to_string()),
        },
        KeyCode::Char('t') => {
            wizard.checks.clear();
            wizard.form_error = None;
            wizard.checking = true;
            start_checks(wizard, base);
        }
        KeyCode::Char('b') => {
            wizard.step = Step::Pairing;
        }
        KeyCode::Char('q') => {
            cancel_pairing(wizard);
            return Ok(());
        }
        _ => {}
    }
    Ok(())
}

fn enter_review(wizard: &mut Wizard, base: &Settings) -> Result<()> {
    wizard.step = Step::Review;
    if wizard.checks.is_empty() && !wizard.checking {
        wizard.checking = true;
        start_checks(wizard, base);
    }
    Ok(())
}

fn start_checks(wizard: &mut Wizard, base: &Settings) {
    let (tx, rx) = mpsc::channel();
    wizard.checks_rx = Some(rx);
    let api_key = wizard.api_key.trim().to_string();
    let provider = PRESETS[wizard.preset_idx].provider.to_string();
    let base_url = wizard.base_url.trim().to_string();
    let model = wizard.model.trim().to_string();
    let token = wizard.telegram_token.trim().to_string();
    let search_provider = SEARCH_LABELS[wizard.search_idx].0.to_string();
    let feeds = base.config.search.feeds.clone();
    std::thread::spawn(move || {
        let client = match reqwest::blocking::Client::builder()
            .timeout(Duration::from_secs(20))
            .build()
        {
            Ok(client) => client,
            Err(error) => {
                let _ = tx.send(vec![Check {
                    name: "HTTP client".into(),
                    ok: false,
                    detail: error.to_string(),
                }]);
                return;
            }
        };
        let mut checks = vec![check_llm(&client, &provider, &base_url, &model, &api_key)];
        checks.push(check_search(&client, &search_provider, &feeds));
        checks.push(check_telegram(&client, &token));
        let _ = tx.send(checks);
    });
}

fn receive_checks(wizard: &mut Wizard) {
    if let Some(rx) = &wizard.checks_rx
        && let Ok(checks) = rx.try_recv()
    {
        wizard.checks = checks;
        wizard.checking = false;
        wizard.checks_rx = None;
    }
}

fn check_llm(
    client: &reqwest::blocking::Client,
    provider: &str,
    base_url: &str,
    model: &str,
    api_key: &str,
) -> Check {
    let name = format!("LLM ({model})");
    if base_url.is_empty() || model.is_empty() {
        return Check {
            name,
            ok: false,
            detail: "base URL and model are required".into(),
        };
    }
    let kind = match provider {
        "anthropic" => ProviderKind::Anthropic,
        "gemini" => ProviderKind::Gemini,
        _ => ProviderKind::OpenAiCompatible,
    };
    let response = match kind {
        ProviderKind::OpenAiCompatible => {
            let url = format!("{}/chat/completions", base_url.trim_end_matches('/'));
            let mut body = json!({
                "model": model,
                "messages": [{"role": "user", "content": "Reply with OK."}],
                "max_tokens": 8,
            });
            if base_url.contains("deepseek.com") {
                body["thinking"] = json!({"type": "disabled"});
            }
            client
                .post(url)
                .bearer_auth(api_key)
                .json(&body)
                .send()
                .map(|response| response.status().is_success())
        }
        ProviderKind::Anthropic => {
            let url = format!("{}/v1/messages", base_url.trim_end_matches('/'));
            client
                .post(url)
                .header("x-api-key", api_key)
                .header("anthropic-version", "2023-06-01")
                .json(&json!({
                    "model": model,
                    "max_tokens": 8,
                    "messages": [{"role": "user", "content": "Reply with OK."}]
                }))
                .send()
                .map(|response| response.status().is_success())
        }
        ProviderKind::Gemini => {
            let model = model.trim_start_matches("models/");
            let url = format!(
                "{}/v1beta/models/{}:generateContent",
                base_url.trim_end_matches('/'),
                model
            );
            client
                .post(url)
                .header("x-goog-api-key", api_key)
                .json(&json!({
                    "contents": [{"role": "user", "parts": [{"text": "Reply with OK."}]}],
                    "generationConfig": {"maxOutputTokens": 8}
                }))
                .send()
                .map(|response| response.status().is_success())
        }
    };
    match response {
        Ok(true) => Check {
            name,
            ok: true,
            detail: "connected".into(),
        },
        Ok(false) => Check {
            name,
            ok: false,
            detail: "the provider rejected the key, model or URL".into(),
        },
        Err(_) => Check {
            name,
            ok: false,
            detail: "network error while contacting the provider".into(),
        },
    }
}

fn check_search(
    client: &reqwest::blocking::Client,
    provider: &str,
    feeds: &[crate::config::FeedConfig],
) -> Check {
    let name = format!("Search ({provider})");
    let mut errors = Vec::new();
    let want_rss = provider.starts_with("rss") || provider == "both";
    let want_gdelt = provider.contains("gdelt") || provider == "both";
    if want_rss {
        match feeds.first() {
            Some(feed) => match client
                .get(&feed.url)
                .header("accept", "application/rss+xml, application/xml, */*")
                .send()
            {
                Ok(response) if response.status().is_success() => {}
                Ok(response) => {
                    errors.push(format!("{} returned {}", feed.name, response.status()))
                }
                Err(error) => errors.push(format!("{} unreachable: {error}", feed.name)),
            },
            None => errors.push("no feeds configured".into()),
        }
    }
    if want_gdelt {
        match client
            .get("https://api.gdeltproject.org/api/v2/doc/doc")
            .query(&[
                ("query", "news"),
                ("mode", "artlist"),
                ("format", "json"),
                ("timespan", "1h"),
                ("maxrecords", "1"),
            ])
            .send()
        {
            Ok(response) if response.status().is_success() => {}
            Ok(response) if response.status().as_u16() == 429 => {
                errors.push("GDELT is rate limiting this IP (try again shortly)".into())
            }
            Ok(response) => errors.push(format!("GDELT returned {}", response.status())),
            Err(error) => errors.push(format!("GDELT unreachable: {error}")),
        }
    }
    if errors.is_empty() {
        Check {
            name,
            ok: true,
            detail: "reachable".into(),
        }
    } else {
        Check {
            name,
            ok: false,
            detail: errors.join("; "),
        }
    }
}

fn check_telegram(client: &reqwest::blocking::Client, token: &str) -> Check {
    let name = "Telegram bot".to_string();
    if token.trim().is_empty() {
        return Check {
            name,
            ok: false,
            detail: "bot token is empty".into(),
        };
    }
    let result = client
        .get(format!("https://api.telegram.org/bot{token}/getMe"))
        .send()
        .and_then(|response| response.json::<serde_json::Value>());
    match result {
        Ok(value) if value["ok"].as_bool().unwrap_or(false) => Check {
            name,
            ok: true,
            detail: format!("@{}", value["result"]["username"].as_str().unwrap_or("bot")),
        },
        Ok(value) => Check {
            name,
            ok: false,
            detail: value["description"]
                .as_str()
                .unwrap_or("Telegram rejected the token")
                .to_string(),
        },
        Err(_) => Check {
            name,
            ok: false,
            detail: "network error while contacting Telegram".into(),
        },
    }
}

fn start_pairing(wizard: &mut Wizard) -> Result<()> {
    cancel_pairing(wizard);
    let token = wizard.telegram_token.trim().to_string();
    if token.is_empty() {
        wizard.form_error = Some("Enter the Telegram bot token first".into());
        return Ok(());
    }
    let code = pairing_code();
    wizard.pairing_code = code.clone();
    wizard.pairing_status = "Send this code to your bot in a private chat.".to_string();
    let (tx, rx) = mpsc::channel();
    wizard.pairing_rx = Some(rx);
    let cancel = Arc::new(AtomicBool::new(false));
    wizard.pairing_cancel = Some(cancel.clone());
    std::thread::spawn(move || {
        match crate::pair::wait_for_pair(&token, &code, Duration::from_secs(600), &cancel) {
            Ok(outcome) => {
                let _ = tx.send(PairMsg::Paired {
                    chat_id: outcome.chat_id,
                    user_id: outcome.user_id,
                    username: outcome.username,
                });
            }
            Err(error) => {
                let _ = tx.send(PairMsg::Failed(error.to_string()));
            }
        }
    });
    Ok(())
}

fn cancel_pairing(wizard: &mut Wizard) {
    if let Some(cancel) = wizard.pairing_cancel.take() {
        cancel.store(true, Ordering::Relaxed);
    }
    wizard.pairing_rx = None;
}

fn receive_pairing(wizard: &mut Wizard, base: &Settings) {
    let Some(rx) = wizard.pairing_rx.take() else {
        return;
    };
    match rx.try_recv() {
        Ok(PairMsg::Paired {
            chat_id,
            user_id,
            username,
        }) => {
            wizard.paired_chat_id = Some(chat_id);
            wizard.paired_user_id = Some(user_id);
            wizard.paired_label = Some(username);
            wizard.pairing_status = "Paired. This chat is now the only authorised user.".into();
            wizard.pairing_cancel = None;
            wizard.checks.clear();
            wizard.step = Step::Review;
            wizard.checking = true;
            start_checks(wizard, base);
        }
        Ok(PairMsg::Failed(error)) => {
            wizard.pairing_status = error;
            wizard.pairing_cancel = None;
        }
        Err(mpsc::TryRecvError::Disconnected) => {}
        Err(mpsc::TryRecvError::Empty) => {
            wizard.pairing_rx = Some(rx);
        }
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

fn check_list(items: &[String]) -> Result<()> {
    if items.len() > 12 {
        bail!("use at most 12 comma-separated items");
    }
    for item in items {
        if item.chars().count() > 80 {
            bail!("each item must be 80 characters or fewer");
        }
    }
    Ok(())
}

fn valid_region(value: &str) -> bool {
    let value = value.trim();
    !value.is_empty()
        && value.chars().count() <= 64
        && value
            .chars()
            .all(|ch| ch.is_alphanumeric() || matches!(ch, '-' | ' ' | '/' | ','))
}

fn valid_language(value: &str) -> bool {
    let value = value.trim();
    !value.is_empty()
        && value.chars().count() <= 32
        && value
            .chars()
            .all(|ch| ch.is_alphanumeric() || matches!(ch, '-' | '_'))
}

fn normalize_schedule(value: &str) -> Result<String> {
    let mut parts = value.split_whitespace();
    let time = parts
        .next()
        .ok_or_else(|| anyhow::anyhow!("use HH:MM and a timezone"))?;
    parse_send_time(time)?;
    let timezone = parts
        .next()
        .ok_or_else(|| anyhow::anyhow!("use HH:MM Area/City, e.g. 10:00 Australia/Melbourne"))?;
    parse_timezone(timezone)?;
    if parts.next().is_some() {
        bail!("use HH:MM Area/City, e.g. 10:00 Australia/Melbourne");
    }
    Ok(format!("{time} {timezone}"))
}

fn build_settings(wizard: &Wizard, base: &Settings) -> Result<Settings> {
    let mut settings = base.clone();
    let preset = &PRESETS[wizard.preset_idx];
    settings.config.llm.provider = preset.provider.to_string();
    settings.config.llm.base_url = wizard.base_url.trim().trim_end_matches('/').to_string();
    settings.config.llm.model = wizard.model.trim().to_string();
    settings.config.search.provider = SEARCH_LABELS[wizard.search_idx].0.to_string();
    settings.config.region = wizard.region.trim().to_string();
    settings.config.language = wizard.language.trim().to_string();
    settings.config.interests = wizard.interests.clone();
    settings.config.avoid = split_list(&wizard.avoid);
    settings.config.report.length = LENGTH_OPTIONS[wizard.length_idx].0.to_string();
    settings.config.report.tone = TONE_OPTIONS[wizard.tone_idx].0.to_string();
    settings.config.report.enabled_sections = wizard.enabled_sections.clone();
    let schedule = normalize_schedule(&wizard.schedule)?;
    let mut parts = schedule.split_whitespace();
    if let (Some(time), Some(timezone)) = (parts.next(), parts.next()) {
        settings.config.schedule.send_time = time.to_string();
        settings.config.schedule.timezone = timezone.to_string();
    }
    settings.config.llm.thinking = if wizard.base_url.contains("deepseek.com") {
        Some("disabled".to_string())
    } else {
        None
    };
    if wizard.paired_chat_id.is_some() {
        settings.config.delivery.telegram.paired_chat_id = wizard.paired_chat_id;
        settings.config.delivery.telegram.paired_user_id = wizard.paired_user_id;
    }
    if !wizard.api_key.trim().is_empty() {
        settings.secrets.llm.api_key = Some(wizard.api_key.trim().to_string());
    }
    if !wizard.telegram_token.trim().is_empty() {
        settings.secrets.telegram.bot_token = Some(wizard.telegram_token.trim().to_string());
    }
    parse_send_time(&settings.config.schedule.send_time)?;
    parse_timezone(&settings.config.schedule.timezone)?;
    settings.validate()?;
    if settings.secrets.llm.api_key.is_none() {
        bail!("no API key set");
    }
    if settings.secrets.telegram.bot_token.is_none() {
        bail!("no Telegram bot token set");
    }
    if settings.config.delivery.telegram.paired_chat_id.is_none() {
        bail!("Telegram is not paired; pair a chat before saving");
    }
    let briefing = Briefing::load(&settings.paths.briefing(&settings.config))?;
    briefing.validate_enabled(&settings.config)?;
    Ok(settings)
}

fn draw(frame: &mut ratatui::Frame<'_>, wizard: &Wizard, base: &Settings) {
    let [header, body, footer] = Layout::vertical([
        Constraint::Length(3),
        Constraint::Min(8),
        Constraint::Length(5),
    ])
    .areas(frame.area());

    let title = format!(
        " Newsy setup  step {}/16  {} ",
        wizard.step.number(),
        match wizard.step {
            Step::Provider => "model provider",
            Step::Model => "model",
            Step::BaseUrl => "endpoint",
            Step::ApiKey => "API key",
            Step::Region => "region",
            Step::Language => "language",
            Step::Interests => "interests",
            Step::Avoid => "what to skip",
            Step::Length => "briefing length",
            Step::Tone => "tone",
            Step::Sections => "sections",
            Step::Schedule => "schedule",
            Step::Search => "search",
            Step::Telegram => "telegram",
            Step::Pairing => "pairing",
            Step::Review => "review",
        }
    );
    frame.render_widget(
        Paragraph::new(title).style(
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        ),
        header,
    );

    let block = Block::bordered().title(" Configure ");
    let inner = block.inner(body);
    frame.render_widget(block, body);

    let lines: Vec<Line> = match wizard.step {
        Step::Provider => {
            let mut lines = vec![
                Line::from("Choose the model provider. You can change this later."),
                Line::from(""),
            ];
            for (index, preset) in PRESETS.iter().enumerate() {
                let prefix = if index == wizard.preset_idx {
                    Span::styled(
                        "> ",
                        Style::default()
                            .fg(Color::Cyan)
                            .add_modifier(Modifier::BOLD),
                    )
                } else {
                    Span::raw("  ")
                };
                let label = if index == wizard.preset_idx {
                    Span::styled(
                        preset.label,
                        Style::default()
                            .fg(Color::Cyan)
                            .add_modifier(Modifier::BOLD),
                    )
                } else {
                    Span::raw(preset.label)
                };
                lines.push(Line::from(vec![prefix, label]));
            }
            lines.push(Line::from(""));
            lines.push(Line::from(format!(
                "Current: {} / {}",
                base.config.llm.provider, base.config.llm.model
            )));
            lines
        }
        Step::Model => vec![
            Line::from("Model name for the provider."),
            Line::from(""),
            Line::from(wizard.model.clone()),
            Line::from(""),
            Line::from("For DeepSeek the default is deepseek-flash."),
        ],
        Step::BaseUrl => vec![
            Line::from("API base URL. Include /v1 if the provider requires it."),
            Line::from(""),
            Line::from(wizard.base_url.clone()),
            Line::from(""),
            Line::from("DeepSeek: https://api.deepseek.com"),
            Line::from("OpenAI: https://api.openai.com/v1"),
            Line::from("Ollama: http://localhost:11434/v1"),
        ],
        Step::ApiKey => vec![
            Line::from(
                "Paste the LLM API key. Input is hidden; it is written only to secrets.toml.",
            ),
            Line::from(""),
            Line::from(mask(&wizard.api_key)),
            Line::from(""),
            Line::from(format!("Key hint: {}", PRESETS[wizard.preset_idx].hint)),
        ],
        Step::Region => vec![
            Line::from("Where should local and regional news focus?"),
            Line::from("Examples: AU, Melbourne, New York, Global."),
            Line::from(""),
            Line::from(wizard.region.clone()),
        ],
        Step::Language => vec![
            Line::from("What language should the briefing be written in?"),
            Line::from("Use a BCP-47 tag. Examples: en-AU, en, fr, es-ES."),
            Line::from(""),
            Line::from(wizard.language.clone()),
        ],
        Step::Interests => {
            let mut lines = vec![
                Line::from("What do you care about? Space toggles; pick as many as you like."),
                Line::from("These prioritise coverage; major news is never ignored."),
                Line::from(""),
            ];
            for (index, topic) in TOPICS.iter().enumerate() {
                let active = wizard.interests.iter().any(|item| item == topic);
                let marker = if active { "[x]" } else { "[ ]" };
                let prefix = if index == wizard.topic_cursor {
                    "> "
                } else {
                    "  "
                };
                let style = if index == wizard.topic_cursor {
                    Style::default()
                        .fg(Color::Cyan)
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default()
                };
                lines.push(Line::from(vec![
                    Span::styled(prefix, Style::default().fg(Color::Cyan)),
                    Span::styled(format!("{marker} {topic}"), style),
                ]));
            }
            lines
        }
        Step::Avoid => vec![
            Line::from("Anything you do not want? Comma-separated, optional."),
            Line::from("Examples: celebrity gossip, sports results, crypto price talk."),
            Line::from(""),
            Line::from(wizard.avoid.clone()),
        ],
        Step::Length => {
            let mut lines = vec![
                Line::from("How long should the daily briefing be?"),
                Line::from(""),
            ];
            for (index, (_, label)) in LENGTH_OPTIONS.iter().enumerate() {
                let active = index == wizard.length_idx;
                lines.push(Line::from(vec![
                    Span::styled(
                        if active { "> " } else { "  " },
                        Style::default().fg(Color::Cyan),
                    ),
                    Span::styled(
                        *label,
                        if active {
                            Style::default()
                                .fg(Color::Cyan)
                                .add_modifier(Modifier::BOLD)
                        } else {
                            Style::default()
                        },
                    ),
                ]));
            }
            lines
        }
        Step::Tone => {
            let mut lines = vec![Line::from("What tone should it use?"), Line::from("")];
            for (index, (_, label)) in TONE_OPTIONS.iter().enumerate() {
                let active = index == wizard.tone_idx;
                lines.push(Line::from(vec![
                    Span::styled(
                        if active { "> " } else { "  " },
                        Style::default().fg(Color::Cyan),
                    ),
                    Span::styled(
                        *label,
                        if active {
                            Style::default()
                                .fg(Color::Cyan)
                                .add_modifier(Modifier::BOLD)
                        } else {
                            Style::default()
                        },
                    ),
                ]));
            }
            lines
        }
        Step::Sections => {
            let mut lines = vec![
                Line::from("Which sections should run each day? Space toggles."),
                Line::from(""),
            ];
            for (index, section) in wizard.sections.iter().enumerate() {
                let active = wizard
                    .enabled_sections
                    .iter()
                    .any(|item| item == &section.id);
                let marker = if active { "[x]" } else { "[ ]" };
                let prefix = if index == wizard.section_cursor {
                    "> "
                } else {
                    "  "
                };
                let style = if index == wizard.section_cursor {
                    Style::default()
                        .fg(Color::Cyan)
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default()
                };
                lines.push(Line::from(vec![
                    Span::styled(prefix, Style::default().fg(Color::Cyan)),
                    Span::styled(format!("{marker} {}", section.title), style),
                ]));
            }
            lines
        }
        Step::Schedule => vec![
            Line::from("When should the daily briefing arrive?"),
            Line::from("Use HH:MM followed by an IANA timezone."),
            Line::from(""),
            Line::from(wizard.schedule.clone()),
            Line::from(""),
            Line::from("Example: 10:00 Australia/Melbourne"),
        ],
        Step::Search => {
            let mut lines = vec![
                Line::from(
                    "Choose how Newsy discovers stories. All options are free and need no key.",
                ),
                Line::from(""),
            ];
            for (index, (id, label)) in SEARCH_LABELS.iter().enumerate() {
                let active = index == wizard.search_idx;
                lines.push(Line::from(vec![
                    Span::styled(
                        if active { "> " } else { "  " },
                        Style::default().fg(Color::Cyan),
                    ),
                    Span::styled(
                        *label,
                        if active {
                            Style::default()
                                .fg(Color::Cyan)
                                .add_modifier(Modifier::BOLD)
                        } else {
                            Style::default()
                        },
                    ),
                    Span::raw(format!("  [{id}]")),
                ]));
            }
            lines.push(Line::from(""));
            lines.push(Line::from(format!(
                "{} publisher feeds configured. GDELT occasionally rate-limits.",
                base.config.search.feeds.len()
            )));
            lines
        }
        Step::Telegram => vec![
            Line::from("Paste the bot token from @BotFather. Create a bot named Newsy first."),
            Line::from(""),
            Line::from(mask(&wizard.telegram_token)),
            Line::from(""),
            Line::from("The token is stored in secrets.toml, never sent to Telegram."),
        ],
        Step::Pairing => {
            let mut lines = vec![
                Line::from("Pair this bot with your private chat."),
                Line::from(""),
                Line::from(format!("Your code:  {}", wizard.pairing_code)),
                Line::from("Send that exact code to the bot in a private chat."),
                Line::from(""),
            ];
            if let Some(chat_id) = wizard.paired_chat_id {
                lines.push(Line::from(format!(
                    "Currently paired: chat {chat_id}{}",
                    wizard
                        .paired_label
                        .as_ref()
                        .map(|label| format!(" ({label})"))
                        .unwrap_or_default()
                )));
            } else {
                lines.push(Line::from("Not paired yet."));
            }
            if !wizard.pairing_status.is_empty() {
                lines.push(Line::from(""));
                lines.push(Line::from(wizard.pairing_status.clone()));
            }
            lines
        }
        Step::Review => {
            let mut lines = vec![
                Line::from("Review and test. Keys are never shown here."),
                Line::from(""),
                Line::from(format!(
                    "Model: {} ({})",
                    wizard.model, PRESETS[wizard.preset_idx].label
                )),
                Line::from(format!("Endpoint: {}", wizard.base_url)),
                Line::from(format!("Search: {}", SEARCH_LABELS[wizard.search_idx].1)),
                Line::from(format!(
                    "Telegram: {}",
                    wizard
                        .paired_label
                        .clone()
                        .or_else(|| wizard.paired_chat_id.map(|id| format!("chat {id}")))
                        .unwrap_or_else(|| "not paired".into())
                )),
                Line::from(format!(
                    "Region: {} | Language: {}",
                    wizard.region, wizard.language
                )),
                Line::from(format!(
                    "Interests: {}",
                    if wizard.interests.is_empty() {
                        "general news".to_string()
                    } else {
                        wizard.interests.join(", ")
                    }
                )),
                Line::from(format!(
                    "Skip: {}",
                    if wizard.avoid.trim().is_empty() {
                        "nothing specific".to_string()
                    } else {
                        wizard.avoid.clone()
                    }
                )),
                Line::from(format!(
                    "Length: {} | Tone: {}",
                    LENGTH_OPTIONS[wizard.length_idx].0, TONE_OPTIONS[wizard.tone_idx].0
                )),
                Line::from(format!("Sections: {}", wizard.enabled_sections.join(", "))),
                Line::from(format!("Schedule: {}", wizard.schedule)),
                Line::from(""),
            ];
            if wizard.checking {
                lines.push(Line::from("Testing credentials and endpoints..."));
            } else {
                for check in &wizard.checks {
                    let status = if check.ok { "PASS" } else { "FAIL" };
                    let color = if check.ok { Color::Green } else { Color::Red };
                    lines.push(Line::from(vec![
                        Span::styled(
                            format!("{status}  "),
                            Style::default().fg(color).add_modifier(Modifier::BOLD),
                        ),
                        Span::raw(format!("{}: {}", check.name, check.detail)),
                    ]));
                }
            }
            lines.push(Line::from(""));
            lines.push(Line::from("s save   t retest   b back   q quit"));
            lines
        }
    };

    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);

    let footer_text = if let Some(error) = &wizard.form_error {
        Line::from(Span::styled(
            format!("Error: {error}"),
            Style::default().fg(Color::Red),
        ))
    } else {
        Line::from(match wizard.step {
            Step::Provider | Step::Search | Step::Length | Step::Tone => {
                "up/down select   enter next   esc back"
            }
            Step::Interests | Step::Sections => {
                "up/down move   space toggle   enter next   esc back"
            }
            Step::Review => "s save   t retest   b back   q quit",
            Step::Pairing => "enter start/retry pairing   s skip   esc back",
            _ => "enter next   esc back   ctrl-c quit",
        })
    };
    frame.render_widget(
        Paragraph::new(vec![
            footer_text,
            Line::from("Secrets are stored in a separate 0600 file. Telegram never sees API keys."),
        ])
        .block(Block::bordered()),
        footer,
    );
}

fn mask(secret: &str) -> String {
    if secret.is_empty() {
        "(empty)".to_string()
    } else {
        "••••••••••••".to_string()
    }
}
