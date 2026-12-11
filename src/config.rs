use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail};
use chrono_tz::Tz;
use serde::{Deserialize, Serialize};

use crate::util::{atomic_write, parse_send_time, parse_timezone};

pub const SCHEMA_VERSION: u32 = 1;
pub const DEFAULT_SECTIONS: &[&str] = &["top", "local", "world", "business", "tech", "long_read"];

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Config {
    #[serde(default = "default_schema")]
    pub schema_version: u32,
    #[serde(default = "default_region")]
    pub region: String,
    #[serde(default = "default_language")]
    pub language: String,
    #[serde(default = "default_briefing_file")]
    pub briefing_file: String,
    /// Topics the reader cares about, used to prioritise coverage.
    #[serde(default)]
    pub interests: Vec<String>,
    /// Topics or story types to keep out of the briefing.
    #[serde(default)]
    pub avoid: Vec<String>,
    #[serde(default)]
    pub schedule: ScheduleConfig,
    #[serde(default)]
    pub report: ReportConfig,
    #[serde(default)]
    pub llm: LlmConfig,
    #[serde(default)]
    pub search: SearchConfig,
    #[serde(default)]
    pub limits: LimitsConfig,
    #[serde(default)]
    pub delivery: DeliveryConfig,
}

fn default_schema() -> u32 {
    SCHEMA_VERSION
}
fn default_region() -> String {
    "AU".to_string()
}
fn default_language() -> String {
    "en-AU".to_string()
}
fn default_briefing_file() -> String {
    "briefing.toml".to_string()
}

impl Default for Config {
    fn default() -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            region: default_region(),
            language: default_language(),
            briefing_file: default_briefing_file(),
            interests: Vec::new(),
            avoid: Vec::new(),
            schedule: ScheduleConfig::default(),
            report: ReportConfig::default(),
            llm: LlmConfig::default(),
            search: SearchConfig::default(),
            limits: LimitsConfig::default(),
            delivery: DeliveryConfig::default(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ScheduleConfig {
    #[serde(default = "default_timezone")]
    pub timezone: String,
    #[serde(default = "default_send_time")]
    pub send_time: String,
    #[serde(default)]
    pub paused: bool,
}

fn default_timezone() -> String {
    "Australia/Melbourne".to_string()
}
fn default_send_time() -> String {
    "10:00".to_string()
}

impl Default for ScheduleConfig {
    fn default() -> Self {
        Self {
            timezone: default_timezone(),
            send_time: default_send_time(),
            paused: false,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ReportConfig {
    #[serde(default = "default_sections")]
    pub enabled_sections: Vec<String>,
    /// short | standard | deep
    #[serde(default = "default_length")]
    pub length: String,
    /// neutral | analytical | conversational
    #[serde(default = "default_tone")]
    pub tone: String,
    /// Require one model-driven fact-check pass before delivery.
    #[serde(default = "default_true")]
    pub fact_check: bool,
}

fn default_true() -> bool {
    true
}

fn default_length() -> String {
    "standard".to_string()
}
fn default_tone() -> String {
    "analytical".to_string()
}

fn default_sections() -> Vec<String> {
    DEFAULT_SECTIONS.iter().map(|s| (*s).to_string()).collect()
}

impl Default for ReportConfig {
    fn default() -> Self {
        Self {
            enabled_sections: default_sections(),
            length: default_length(),
            tone: default_tone(),
            fact_check: true,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProviderKind {
    OpenAiCompatible,
    Anthropic,
    Gemini,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LlmConfig {
    #[serde(default = "default_llm_provider")]
    pub provider: String,
    #[serde(default = "default_base_url")]
    pub base_url: String,
    #[serde(default = "default_model")]
    pub model: String,
    #[serde(default = "default_max_output")]
    pub max_output_tokens: u32,
    #[serde(default)]
    pub temperature: Option<f32>,
    /// DeepSeek's thinking mode is on by default. "disabled" adds the vendor
    /// field only for deepseek.com endpoints; other values are ignored there.
    #[serde(default)]
    pub thinking: Option<String>,
    #[serde(default)]
    pub pricing: Pricing,
}

fn default_llm_provider() -> String {
    "openai_compatible".to_string()
}
fn default_base_url() -> String {
    "https://api.deepseek.com".to_string()
}
fn default_model() -> String {
    "deepseek-flash".to_string()
}
fn default_max_output() -> u32 {
    4096
}

impl Default for LlmConfig {
    fn default() -> Self {
        Self {
            provider: default_llm_provider(),
            base_url: default_base_url(),
            model: default_model(),
            max_output_tokens: default_max_output(),
            temperature: None,
            thinking: Some("disabled".to_string()),
            pricing: Pricing::default(),
        }
    }
}

impl ProviderKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ProviderKind::OpenAiCompatible => "openai_compatible",
            ProviderKind::Anthropic => "anthropic",
            ProviderKind::Gemini => "gemini",
        }
    }
}

impl LlmConfig {
    pub fn kind(&self) -> ProviderKind {
        match self.provider.to_ascii_lowercase().as_str() {
            "anthropic" | "claude" => ProviderKind::Anthropic,
            "gemini" | "google" => ProviderKind::Gemini,
            _ => ProviderKind::OpenAiCompatible,
        }
    }

    pub fn is_deepseek(&self) -> bool {
        self.base_url.contains("deepseek.com")
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Pricing {
    #[serde(default = "default_input_price")]
    pub input_per_mtok: f64,
    #[serde(default = "default_output_price")]
    pub output_per_mtok: f64,
}

fn default_input_price() -> f64 {
    0.28
}
fn default_output_price() -> f64 {
    0.42
}

impl Default for Pricing {
    fn default() -> Self {
        Self {
            input_per_mtok: default_input_price(),
            output_per_mtok: default_output_price(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SearchConfig {
    #[serde(default = "default_search_provider")]
    pub provider: String,
    #[serde(default = "default_feeds")]
    pub feeds: Vec<FeedConfig>,
    #[serde(default = "default_search_limit")]
    pub max_results: usize,
}

fn default_search_provider() -> String {
    "rss".to_string()
}
fn default_search_limit() -> usize {
    12
}

impl Default for SearchConfig {
    fn default() -> Self {
        Self {
            provider: default_search_provider(),
            feeds: default_feeds(),
            max_results: default_search_limit(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FeedConfig {
    pub name: String,
    pub url: String,
    #[serde(default = "default_category")]
    pub category: String,
}

fn default_category() -> String {
    "world".to_string()
}

pub fn default_feeds() -> Vec<FeedConfig> {
    let raw = [
        (
            "ABC News",
            "https://www.abc.net.au/news/feed/51120/rss.xml",
            "local",
        ),
        (
            "The Guardian Australia",
            "https://www.theguardian.com/australia-news/rss",
            "local",
        ),
        (
            "Sydney Morning Herald",
            "https://www.smh.com.au/rss/national.xml",
            "local",
        ),
        (
            "BBC World",
            "https://feeds.bbci.co.uk/news/world/rss.xml",
            "world",
        ),
        (
            "The Guardian World",
            "https://www.theguardian.com/world/rss",
            "world",
        ),
        (
            "Al Jazeera",
            "https://www.aljazeera.com/xml/rss/all.xml",
            "world",
        ),
        ("NPR World", "https://feeds.npr.org/1004/rss.xml", "world"),
        (
            "BBC Business",
            "https://feeds.bbci.co.uk/news/business/rss.xml",
            "business",
        ),
        (
            "The Guardian Business",
            "https://www.theguardian.com/business/rss",
            "business",
        ),
        (
            "BBC Technology",
            "https://feeds.bbci.co.uk/news/technology/rss.xml",
            "tech",
        ),
        (
            "The Guardian Technology",
            "https://www.theguardian.com/technology/rss",
            "tech",
        ),
        (
            "Ars Technica",
            "https://feeds.arstechnica.com/arstechnica/index",
            "tech",
        ),
        ("TechCrunch", "https://techcrunch.com/feed/", "tech"),
    ];
    raw.into_iter()
        .map(|(name, url, category)| FeedConfig {
            name: name.to_string(),
            url: url.to_string(),
            category: category.to_string(),
        })
        .collect()
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LimitsConfig {
    #[serde(default = "default_tool_calls")]
    pub tool_calls: usize,
    #[serde(default = "default_total_tokens")]
    pub total_tokens: u64,
    #[serde(default = "default_model_turns")]
    pub max_model_turns: usize,
    #[serde(default = "default_run_timeout")]
    pub run_timeout_secs: u64,
    #[serde(default = "default_fetch_concurrency")]
    pub fetch_concurrency: usize,
    #[serde(default = "default_fetch_timeout")]
    pub fetch_timeout_secs: u64,
    #[serde(default = "default_article_chars")]
    pub article_max_chars: usize,
    #[serde(default = "default_domain_delay")]
    pub per_domain_delay_ms: u64,
    #[serde(default = "default_max_bytes")]
    pub max_fetch_bytes: usize,
    #[serde(default = "default_followup_calls")]
    pub followup_tool_calls: usize,
    #[serde(default = "default_followup_tokens")]
    pub followup_tokens: u64,
    /// A batch fetch uses one call plus this many page slots.
    #[serde(default = "default_batch_pages")]
    pub max_batch_pages: usize,
}

fn default_tool_calls() -> usize {
    24
}
fn default_total_tokens() -> u64 {
    60_000
}
fn default_model_turns() -> usize {
    14
}
fn default_run_timeout() -> u64 {
    240
}
fn default_fetch_concurrency() -> usize {
    4
}
fn default_fetch_timeout() -> u64 {
    12
}
fn default_article_chars() -> usize {
    8000
}
fn default_domain_delay() -> u64 {
    1000
}
fn default_max_bytes() -> usize {
    3_000_000
}
fn default_followup_calls() -> usize {
    8
}
fn default_followup_tokens() -> u64 {
    20_000
}
fn default_batch_pages() -> usize {
    8
}

impl Default for LimitsConfig {
    fn default() -> Self {
        Self {
            tool_calls: default_tool_calls(),
            total_tokens: default_total_tokens(),
            max_model_turns: default_model_turns(),
            run_timeout_secs: default_run_timeout(),
            fetch_concurrency: default_fetch_concurrency(),
            fetch_timeout_secs: default_fetch_timeout(),
            article_max_chars: default_article_chars(),
            per_domain_delay_ms: default_domain_delay(),
            max_fetch_bytes: default_max_bytes(),
            followup_tool_calls: default_followup_calls(),
            followup_tokens: default_followup_tokens(),
            max_batch_pages: default_batch_pages(),
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct DeliveryConfig {
    #[serde(default)]
    pub telegram: TelegramConfig,
    #[serde(default)]
    pub webhook: WebhookConfig,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct TelegramConfig {
    #[serde(default)]
    pub paired_chat_id: Option<i64>,
    #[serde(default)]
    pub paired_user_id: Option<i64>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct WebhookConfig {
    #[serde(default)]
    pub enabled: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Secrets {
    #[serde(default)]
    pub llm: SecretLlm,
    #[serde(default)]
    pub telegram: SecretTelegram,
    #[serde(default)]
    pub webhook: SecretWebhook,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SecretLlm {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SecretTelegram {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot_token: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SecretWebhook {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

#[derive(Clone, Debug)]
pub struct Paths {
    pub home: PathBuf,
}

impl Paths {
    pub fn discover() -> Result<Self> {
        let home = match std::env::var("NEWSY_HOME") {
            Ok(dir) if !dir.trim().is_empty() => PathBuf::from(dir),
            _ => dirs::config_dir()
                .ok_or_else(|| anyhow!("could not locate a config directory; set NEWSY_HOME"))?
                .join("newsy"),
        };
        Ok(Self { home })
    }

    pub fn for_home(home: impl Into<PathBuf>) -> Self {
        Self { home: home.into() }
    }

    pub fn config(&self) -> PathBuf {
        self.home.join("config.toml")
    }
    pub fn secrets(&self) -> PathBuf {
        self.home.join("secrets.toml")
    }
    pub fn database(&self) -> PathBuf {
        self.home.join("newsy.sqlite3")
    }
    pub fn default_briefing(&self) -> PathBuf {
        self.home.join("briefing.toml")
    }
    pub fn briefing(&self, config: &Config) -> PathBuf {
        let path = Path::new(&config.briefing_file);
        if path.is_absolute() {
            path.to_path_buf()
        } else {
            self.home.join(path)
        }
    }
}

fn validate_list(items: &[String], name: &str) -> Result<()> {
    if items.len() > 12 {
        bail!("{name} can contain at most 12 entries");
    }
    for item in items {
        let item = item.trim();
        if item.is_empty() || item.chars().count() > 80 || item.chars().any(char::is_control) {
            bail!("invalid entry in {name}: {item:?}");
        }
    }
    Ok(())
}

#[derive(Clone, Debug)]
pub struct Settings {
    pub paths: Paths,
    pub config: Config,
    pub secrets: Secrets,
}

impl Settings {
    pub fn load(paths: Paths) -> Result<Self> {
        Self::load_with_env(paths, |key| std::env::var(key).ok())
    }

    pub fn load_with_env(paths: Paths, env: impl Fn(&str) -> Option<String>) -> Result<Self> {
        let config = if paths.config().exists() {
            let raw = std::fs::read_to_string(paths.config())
                .with_context(|| format!("read {}", paths.config().display()))?;
            toml::from_str(&raw).with_context(|| format!("parse {}", paths.config().display()))?
        } else {
            Config::default()
        };
        let secrets = if paths.secrets().exists() {
            let raw = std::fs::read_to_string(paths.secrets())
                .with_context(|| format!("read {}", paths.secrets().display()))?;
            toml::from_str(&raw).with_context(|| format!("parse {}", paths.secrets().display()))?
        } else {
            Secrets::default()
        };
        let mut settings = Self {
            paths,
            config,
            secrets,
        };
        settings.apply_env(&env);
        Ok(settings)
    }

    fn apply_env(&mut self, env: &impl Fn(&str) -> Option<String>) {
        let get = |key: &str| env(key).filter(|v| !v.trim().is_empty());
        if let Some(value) = get("NEWSY_LLM_PROVIDER") {
            self.config.llm.provider = value;
        }
        if let Some(value) = get("NEWSY_LLM_MODEL") {
            self.config.llm.model = value;
        }
        if let Some(value) = get("NEWSY_LLM_BASE_URL") {
            self.config.llm.base_url = value;
        }
        if let Some(value) = get("NEWSY_SEARCH_PROVIDER") {
            self.config.search.provider = value;
        }
        if let Some(value) = get("NEWSY_TIMEZONE") {
            self.config.schedule.timezone = value;
        }
        if let Some(value) = get("NEWSY_SEND_TIME") {
            self.config.schedule.send_time = value;
        }
        if let Some(value) = get("NEWSY_REGION") {
            self.config.region = value;
        }
        if let Some(value) = get("NEWSY_LANGUAGE") {
            self.config.language = value;
        }
        if let Some(value) = get("NEWSY_PAUSED")
            && let Ok(parsed) = value.parse::<bool>()
        {
            self.config.schedule.paused = parsed;
        }
        if let Some(value) = get("NEWSY_LLM_API_KEY") {
            self.secrets.llm.api_key = Some(value);
        } else {
            let provider_key = match self.config.llm.kind() {
                ProviderKind::Anthropic => "ANTHROPIC_API_KEY",
                ProviderKind::Gemini => "GEMINI_API_KEY",
                ProviderKind::OpenAiCompatible => {
                    if self.config.llm.is_deepseek() {
                        "DEEPSEEK_API_KEY"
                    } else {
                        "OPENAI_API_KEY"
                    }
                }
            };
            if let Some(value) = get(provider_key) {
                self.secrets.llm.api_key = Some(value);
            }
        }
        if let Some(value) = get("NEWSY_TELEGRAM_BOT_TOKEN") {
            self.secrets.telegram.bot_token = Some(value);
        }
        if let Some(value) = get("NEWSY_WEBHOOK_URL") {
            self.secrets.webhook.url = Some(value);
        }
    }

    pub fn llm_key(&self) -> Result<&str> {
        self.secrets
            .llm
            .api_key
            .as_deref()
            .filter(|key| !key.trim().is_empty())
            .ok_or_else(|| {
                anyhow!("no LLM API key configured; run `newsy setup` or set NEWSY_LLM_API_KEY")
            })
    }

    pub fn telegram_token(&self) -> Result<&str> {
        self.secrets
            .telegram
            .bot_token
            .as_deref()
            .filter(|key| !key.trim().is_empty())
            .ok_or_else(|| {
                anyhow!(
                    "no Telegram bot token configured; run `newsy setup` or set NEWSY_TELEGRAM_BOT_TOKEN"
                )
            })
    }

    pub fn timezone(&self) -> Result<Tz> {
        parse_timezone(&self.config.schedule.timezone)
    }

    pub fn send_time(&self) -> Result<(u32, u32)> {
        parse_send_time(&self.config.schedule.send_time)
    }

    pub fn paired_chat(&self) -> Option<i64> {
        self.config.delivery.telegram.paired_chat_id
    }

    pub fn validate(&self) -> Result<()> {
        let cfg = &self.config;
        if cfg.schema_version != SCHEMA_VERSION {
            bail!(
                "unsupported config schema version {} (this build expects {})",
                cfg.schema_version,
                SCHEMA_VERSION
            );
        }
        if cfg.region.trim().is_empty() || cfg.region.len() > 64 {
            bail!("region must be a short label");
        }
        if cfg.language.trim().is_empty() || cfg.language.len() > 32 {
            bail!("language must be a short tag such as en-AU");
        }
        parse_timezone(&cfg.schedule.timezone)?;
        parse_send_time(&cfg.schedule.send_time)?;
        if cfg.report.enabled_sections.is_empty() {
            bail!("at least one report section must be enabled");
        }
        if !matches!(cfg.report.length.as_str(), "short" | "standard" | "deep") {
            bail!("report.length must be short, standard or deep");
        }
        if !matches!(
            cfg.report.tone.as_str(),
            "neutral" | "analytical" | "conversational"
        ) {
            bail!("report.tone must be neutral, analytical or conversational");
        }
        validate_list(&cfg.interests, "interests")?;
        validate_list(&cfg.avoid, "avoid")?;
        if cfg.llm.model.trim().is_empty() {
            bail!("llm.model cannot be empty");
        }
        if !cfg.llm.base_url.starts_with("http://") && !cfg.llm.base_url.starts_with("https://") {
            bail!("llm.base_url must start with http:// or https://");
        }
        if cfg.llm.max_output_tokens < 256 {
            bail!("llm.max_output_tokens is too small (minimum 256)");
        }
        if let Some(temp) = cfg.llm.temperature
            && !(0.0..=2.0).contains(&temp)
        {
            bail!("llm.temperature must be between 0 and 2");
        }
        if cfg.limits.tool_calls == 0 || cfg.limits.total_tokens < 1000 {
            bail!("limits must allow at least one call and 1000 tokens");
        }
        if cfg.limits.fetch_concurrency == 0 || cfg.limits.fetch_concurrency > 16 {
            bail!("limits.fetch_concurrency must be between 1 and 16");
        }
        if cfg.limits.max_batch_pages == 0 || cfg.limits.max_batch_pages > 20 {
            bail!("limits.max_batch_pages must be between 1 and 20");
        }
        if !matches!(
            cfg.search.provider.to_ascii_lowercase().as_str(),
            "rss" | "feeds" | "gdelt" | "rss+gdelt" | "both"
        ) {
            bail!("search.provider must be rss, gdelt or rss+gdelt");
        }
        if cfg.search.max_results == 0 || cfg.search.max_results > 50 {
            bail!("search.max_results must be between 1 and 50");
        }
        if cfg.search.provider.to_ascii_lowercase().starts_with("rss")
            || cfg.search.provider.eq_ignore_ascii_case("both")
        {
            if cfg.search.feeds.is_empty() {
                bail!("search.feeds cannot be empty when the RSS search provider is enabled");
            }
            for feed in &cfg.search.feeds {
                if !feed.url.starts_with("http://") && !feed.url.starts_with("https://") {
                    bail!("feed URL must be http(s): {}", feed.url);
                }
            }
        }
        if cfg.delivery.webhook.enabled && self.secrets.webhook.url.is_none() {
            bail!("delivery.webhook.enabled is true but no webhook URL is configured");
        }
        Ok(())
    }

    pub fn save_config(&self) -> Result<()> {
        let text = toml::to_string_pretty(&self.config).context("serialise config")?;
        atomic_write(&self.paths.config(), &text, Some(0o644))
    }

    pub fn save_secrets(&self) -> Result<()> {
        let text = toml::to_string_pretty(&self.secrets).context("serialise secrets")?;
        atomic_write(&self.paths.secrets(), &text, Some(0o600))
    }

    pub fn persist(&self) -> Result<()> {
        self.save_config()?;
        self.save_secrets()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn no_env(_: &str) -> Option<String> {
        None
    }

    #[test]
    fn defaults_validate() {
        let dir = tempfile::tempdir().unwrap();
        let settings = Settings::load_with_env(Paths::for_home(dir.path()), no_env).unwrap();
        settings.validate().unwrap();
        assert_eq!(settings.config.schedule.send_time, "10:00");
        assert_eq!(settings.config.schedule.timezone, "Australia/Melbourne");
        assert!(settings.config.report.fact_check);
    }

    #[test]
    fn env_overrides_win() {
        let dir = tempfile::tempdir().unwrap();
        let settings = Settings::load_with_env(Paths::for_home(dir.path()), |key| match key {
            "NEWSY_LLM_MODEL" => Some("test-model".to_string()),
            "NEWSY_LLM_API_KEY" => Some("sk-test".to_string()),
            "NEWSY_TIMEZONE" => Some("Europe/London".to_string()),
            _ => None,
        })
        .unwrap();
        assert_eq!(settings.config.llm.model, "test-model");
        assert_eq!(settings.llm_key().unwrap(), "sk-test");
        assert_eq!(settings.config.schedule.timezone, "Europe/London");
    }

    #[test]
    fn roundtrip_and_permissions() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::for_home(dir.path());
        let mut settings = Settings::load_with_env(paths.clone(), no_env).unwrap();
        settings.config.region = "NZ".to_string();
        settings.secrets.telegram.bot_token = Some("123:abc".to_string());
        settings.persist().unwrap();
        let loaded = Settings::load_with_env(paths.clone(), no_env).unwrap();
        assert_eq!(loaded.config.region, "NZ");
        assert_eq!(
            loaded.secrets.telegram.bot_token.as_deref(),
            Some("123:abc")
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(paths.secrets())
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600);
        }
    }

    #[test]
    fn report_preferences_are_validated() {
        let dir = tempfile::tempdir().unwrap();
        let mut settings = Settings::load_with_env(Paths::for_home(dir.path()), no_env).unwrap();
        settings.config.report.length = "epic".into();
        assert!(settings.validate().is_err());
        settings.config.report.length = "deep".into();
        settings.config.report.tone = "angry".into();
        assert!(settings.validate().is_err());
        settings.config.report.tone = "neutral".into();
        settings.config.interests = vec!["politics".into(), "science".into()];
        settings.config.avoid = vec!["celebrity gossip".into()];
        settings.validate().unwrap();
    }

    #[test]
    fn broken_timezone_fails() {
        let dir = tempfile::tempdir().unwrap();
        let mut settings = Settings::load_with_env(Paths::for_home(dir.path()), no_env).unwrap();
        settings.config.schedule.timezone = "Mars/Olympus".to_string();
        assert!(settings.validate().is_err());
    }
}
