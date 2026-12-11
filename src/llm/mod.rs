use std::sync::Arc;

use anyhow::Result;
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::config::{ProviderKind, Settings};

pub mod anthropic;
pub mod gemini;
pub mod openai;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ToolSpec {
    pub name: String,
    pub description: String,
    pub parameters: Value,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub arguments: Value,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    System,
    User,
    Assistant,
    Tool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Message {
    pub role: Role,
    pub content: String,
    #[serde(default)]
    pub tool_calls: Vec<ToolCall>,
    #[serde(default)]
    pub tool_call_id: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    /// The raw assistant message, kept so provider-specific replay fields
    /// (DeepSeek's reasoning_content) survive the next turn.
    #[serde(default)]
    pub replay: Option<Value>,
}

impl Message {
    pub fn system(content: impl Into<String>) -> Self {
        Self::text(Role::System, content)
    }

    pub fn user(content: impl Into<String>) -> Self {
        Self::text(Role::User, content)
    }

    pub fn assistant(
        content: impl Into<String>,
        tool_calls: Vec<ToolCall>,
        replay: Option<Value>,
    ) -> Self {
        Self {
            role: Role::Assistant,
            content: content.into(),
            tool_calls,
            tool_call_id: None,
            name: None,
            replay,
        }
    }

    pub fn tool(
        name: impl Into<String>,
        id: impl Into<String>,
        content: impl Into<String>,
    ) -> Self {
        Self {
            role: Role::Tool,
            content: content.into(),
            tool_calls: Vec::new(),
            tool_call_id: Some(id.into()),
            name: Some(name.into()),
            replay: None,
        }
    }

    fn text(role: Role, content: impl Into<String>) -> Self {
        Self {
            role,
            content: content.into(),
            tool_calls: Vec::new(),
            tool_call_id: None,
            name: None,
            replay: None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct LlmRequest {
    pub model: String,
    pub messages: Vec<Message>,
    pub tools: Vec<ToolSpec>,
    pub max_output_tokens: u32,
    pub temperature: Option<f32>,
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Usage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cached_input_tokens: u64,
}

impl Usage {
    pub fn add(&mut self, other: Usage) {
        self.input_tokens = self.input_tokens.saturating_add(other.input_tokens);
        self.output_tokens = self.output_tokens.saturating_add(other.output_tokens);
        self.cached_input_tokens = self
            .cached_input_tokens
            .saturating_add(other.cached_input_tokens);
    }

    pub fn total(&self) -> u64 {
        self.input_tokens.saturating_add(self.output_tokens)
    }
}

#[derive(Clone, Debug)]
pub struct LlmTurn {
    pub text: String,
    pub tool_calls: Vec<ToolCall>,
    pub usage: Usage,
    pub stop_reason: Option<String>,
    pub replay: Option<Value>,
}

#[derive(Clone, Debug)]
pub struct ModelInfo {
    pub model: String,
    pub supports_tools: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum LlmError {
    #[error("LLM request failed: {0}")]
    Http(#[from] reqwest::Error),
    #[error("LLM provider returned {status}: {message}")]
    Api { status: u16, message: String },
    #[error("invalid LLM response: {0}")]
    Decode(String),
    #[error("{0}")]
    Config(String),
}

#[async_trait]
pub trait LlmProvider: Send + Sync {
    fn name(&self) -> &str;
    fn model(&self) -> &str;

    /// Upper bound on prompt tokens for this request. Adapters may refine it.
    fn input_token_bound(&self, request: &LlmRequest) -> u64 {
        estimate_request_tokens(request)
    }

    async fn complete(&self, request: LlmRequest) -> Result<LlmTurn, LlmError>;

    async fn check(&self) -> Result<ModelInfo, LlmError> {
        let request = LlmRequest {
            model: self.model().to_string(),
            messages: vec![Message::user(
                "Call the newsy_ping tool with {\"ok\": true}. Do not answer in text.",
            )],
            tools: vec![ToolSpec {
                name: "newsy_ping".to_string(),
                description: "Health check".to_string(),
                parameters: serde_json::json!({
                    "type": "object",
                    "properties": {"ok": {"type": "boolean"}},
                    "required": ["ok"]
                }),
            }],
            max_output_tokens: 256,
            temperature: None,
        };
        let turn = self.complete(request).await?;
        Ok(ModelInfo {
            model: self.model().to_string(),
            supports_tools: !turn.tool_calls.is_empty(),
        })
    }
}

pub fn estimate_request_tokens(request: &LlmRequest) -> u64 {
    let mut chars = 0usize;
    for message in &request.messages {
        chars += message.content.chars().count();
        chars += message.name.as_deref().map(str::len).unwrap_or_default();
        for call in &message.tool_calls {
            chars += call.name.len() + call.arguments.to_string().len();
        }
        if let Some(replay) = &message.replay {
            chars += replay.to_string().len();
        }
        chars += 16;
    }
    chars += serde_json::to_string(&request.tools)
        .map(|s| s.len())
        .unwrap_or(0);
    chars.div_ceil(4) as u64
}

pub fn estimate_cost_micros(usage: Usage, input_per_mtok: f64, output_per_mtok: f64) -> u64 {
    let input = usage.input_tokens as f64 * input_per_mtok / 1_000_000.0;
    let output = usage.output_tokens as f64 * output_per_mtok / 1_000_000.0;
    ((input + output) * 1_000_000.0).round().max(0.0) as u64
}

pub fn build(settings: &Settings) -> Result<Arc<dyn LlmProvider>> {
    let cfg = &settings.config.llm;
    let api_key = settings.llm_key()?.to_string();
    let provider: Arc<dyn LlmProvider> = match cfg.kind() {
        ProviderKind::OpenAiCompatible => Arc::new(openai::OpenAiProvider::new(
            "openai-compatible",
            &cfg.base_url,
            &cfg.model,
            &api_key,
            cfg.thinking.as_deref(),
        )?),
        ProviderKind::Anthropic => Arc::new(anthropic::AnthropicProvider::new(
            &cfg.base_url,
            &cfg.model,
            &api_key,
        )?),
        ProviderKind::Gemini => Arc::new(gemini::GeminiProvider::new(
            &cfg.base_url,
            &cfg.model,
            &api_key,
        )?),
    };
    Ok(provider)
}

pub(crate) fn http_client() -> Result<reqwest::Client, LlmError> {
    reqwest::Client::builder()
        .user_agent(concat!("newsy/", env!("CARGO_PKG_VERSION")))
        .timeout(std::time::Duration::from_secs(180))
        .build()
        .map_err(LlmError::Http)
}

pub(crate) fn error_message(body: &str) -> String {
    if let Ok(value) = serde_json::from_str::<Value>(body)
        && let Some(message) = value
            .pointer("/error/message")
            .or_else(|| value.pointer("/message"))
            .and_then(Value::as_str)
    {
        return message.chars().take(500).collect();
    }
    body.chars().take(500).collect()
}

pub(crate) fn value_as_string(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(parts)) => parts
            .iter()
            .filter_map(|part| {
                part.get("text")
                    .and_then(Value::as_str)
                    .or_else(|| part.as_str())
            })
            .collect::<Vec<_>>()
            .join(""),
        Some(other) => other.to_string(),
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_bound_grows_with_content() {
        let small = LlmRequest {
            model: "m".into(),
            messages: vec![Message::user("hi")],
            tools: vec![],
            max_output_tokens: 10,
            temperature: None,
        };
        let large = LlmRequest {
            messages: vec![Message::user("word ".repeat(4000))],
            ..small.clone()
        };
        assert!(estimate_request_tokens(&large) > estimate_request_tokens(&small) + 500);
    }

    #[test]
    fn cost_math() {
        let usage = Usage {
            input_tokens: 1_000_000,
            output_tokens: 1_000_000,
            cached_input_tokens: 0,
        };
        assert_eq!(estimate_cost_micros(usage, 1.0, 2.0), 3_000_000);
    }
}
