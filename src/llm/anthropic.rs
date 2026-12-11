use async_trait::async_trait;
use serde_json::{Value, json};

use super::{
    LlmError, LlmProvider, LlmRequest, LlmTurn, Role, ToolCall, Usage, error_message, http_client,
};

pub struct AnthropicProvider {
    base_url: String,
    model: String,
    api_key: String,
    client: reqwest::Client,
}

impl AnthropicProvider {
    pub fn new(base_url: &str, model: &str, api_key: &str) -> Result<Self, LlmError> {
        if model.trim().is_empty() {
            return Err(LlmError::Config("model cannot be empty".into()));
        }
        Ok(Self {
            base_url: base_url.trim_end_matches('/').to_string(),
            model: model.to_string(),
            api_key: api_key.to_string(),
            client: http_client()?,
        })
    }

    fn endpoint(&self) -> String {
        if self.base_url.ends_with("/v1/messages") {
            self.base_url.clone()
        } else {
            format!("{}/v1/messages", self.base_url)
        }
    }
}

#[async_trait]
impl LlmProvider for AnthropicProvider {
    fn name(&self) -> &str {
        "anthropic"
    }

    fn model(&self) -> &str {
        &self.model
    }

    async fn complete(&self, request: LlmRequest) -> Result<LlmTurn, LlmError> {
        let payload = build_payload(&request);
        let response = self
            .client
            .post(self.endpoint())
            .header("x-api-key", &self.api_key)
            .header("anthropic-version", "2023-06-01")
            .header("content-type", "application/json")
            .json(&payload)
            .send()
            .await?;
        let status = response.status();
        let body = response.text().await?;
        if !status.is_success() {
            return Err(LlmError::Api {
                status: status.as_u16(),
                message: error_message(&body),
            });
        }
        parse_response(&body)
    }
}

pub(crate) fn build_payload(request: &LlmRequest) -> Value {
    let system = request
        .messages
        .iter()
        .filter(|message| message.role == Role::System)
        .map(|message| message.content.as_str())
        .collect::<Vec<_>>()
        .join("\n\n");

    let mut messages: Vec<Value> = Vec::new();
    let mut index = 0;
    while index < request.messages.len() {
        let message = &request.messages[index];
        match message.role {
            Role::System => index += 1,
            Role::User => {
                messages.push(json!({
                    "role": "user",
                    "content": [{"type": "text", "text": message.content}]
                }));
                index += 1;
            }
            Role::Assistant => {
                let mut blocks = Vec::new();
                if !message.content.trim().is_empty() {
                    blocks.push(json!({"type": "text", "text": message.content}));
                }
                for call in &message.tool_calls {
                    blocks.push(json!({
                        "type": "tool_use",
                        "id": call.id,
                        "name": call.name,
                        "input": call.arguments,
                    }));
                }
                if blocks.is_empty() {
                    blocks.push(json!({"type": "text", "text": "(no content)"}));
                }
                messages.push(json!({"role": "assistant", "content": blocks}));
                index += 1;
            }
            Role::Tool => {
                let mut results = Vec::new();
                while index < request.messages.len() && request.messages[index].role == Role::Tool {
                    let tool = &request.messages[index];
                    results.push(json!({
                        "type": "tool_result",
                        "tool_use_id": tool.tool_call_id.clone().unwrap_or_default(),
                        "content": tool.content,
                    }));
                    index += 1;
                }
                messages.push(json!({"role": "user", "content": results}));
            }
        }
    }

    let tools: Vec<Value> = request
        .tools
        .iter()
        .map(|tool| {
            json!({
                "name": tool.name,
                "description": tool.description,
                "input_schema": tool.parameters,
            })
        })
        .collect();

    let mut body = json!({
        "model": request.model,
        "max_tokens": request.max_output_tokens,
        "messages": messages,
    });
    if !system.is_empty() {
        body["system"] = Value::String(system);
    }
    if !tools.is_empty() {
        body["tools"] = Value::Array(tools);
    }
    if let Some(temperature) = request.temperature {
        body["temperature"] = json!(temperature);
    }
    body
}

pub(crate) fn parse_response(body: &str) -> Result<LlmTurn, LlmError> {
    let value: Value =
        serde_json::from_str(body).map_err(|e| LlmError::Decode(format!("{e}: {body}")))?;
    let blocks = value
        .get("content")
        .and_then(Value::as_array)
        .ok_or_else(|| LlmError::Decode("missing content blocks".into()))?;
    let mut text = String::new();
    let mut tool_calls = Vec::new();
    for (index, block) in blocks.iter().enumerate() {
        match block.get("type").and_then(Value::as_str) {
            Some("text") => {
                if let Some(part) = block.get("text").and_then(Value::as_str) {
                    text.push_str(part);
                }
            }
            Some("tool_use") => {
                let name = block
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown")
                    .to_string();
                tool_calls.push(ToolCall {
                    id: block
                        .get("id")
                        .and_then(Value::as_str)
                        .map(ToString::to_string)
                        .unwrap_or_else(|| format!("toolu_{index}")),
                    name,
                    arguments: block.get("input").cloned().unwrap_or_else(|| json!({})),
                });
            }
            _ => {}
        }
    }
    let usage = Usage {
        input_tokens: value
            .pointer("/usage/input_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0),
        output_tokens: value
            .pointer("/usage/output_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0),
        cached_input_tokens: value
            .pointer("/usage/cache_read_input_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0),
    };
    Ok(LlmTurn {
        text,
        tool_calls,
        usage,
        stop_reason: value
            .get("stop_reason")
            .and_then(Value::as_str)
            .map(ToString::to_string),
        replay: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::{Message, ToolSpec};

    fn request() -> LlmRequest {
        LlmRequest {
            model: "claude-test".into(),
            messages: vec![
                Message::system("rules"),
                Message::user("question"),
                Message::assistant(
                    "",
                    vec![ToolCall {
                        id: "toolu_1".into(),
                        name: "web_search".into(),
                        arguments: json!({"query": "q"}),
                    }],
                    None,
                ),
                Message::tool("web_search", "toolu_1", "{\"results\":[]}"),
                Message::tool("web_search", "toolu_2", "{\"results\":[]}"),
            ],
            tools: vec![ToolSpec {
                name: "web_search".into(),
                description: "search".into(),
                parameters: json!({"type": "object"}),
            }],
            max_output_tokens: 700,
            temperature: None,
        }
    }

    #[test]
    fn payload_groups_tool_results() {
        let payload = build_payload(&request());
        assert_eq!(payload["system"], "rules");
        assert_eq!(payload["messages"][1]["content"][0]["type"], "tool_use");
        assert_eq!(payload["messages"][2]["role"], "user");
        assert_eq!(
            payload["messages"][2]["content"].as_array().unwrap().len(),
            2
        );
        assert_eq!(payload["tools"][0]["input_schema"]["type"], "object");
    }

    #[test]
    fn parses_text_and_tools() {
        let body = r#"{
            "content":[{"type":"text","text":"searching"},
                       {"type":"tool_use","id":"toolu_2","name":"fetch_page","input":{"url":"https://e.com"}}],
            "stop_reason":"tool_use",
            "usage":{"input_tokens":50,"output_tokens":12,"cache_read_input_tokens":40}
        }"#;
        let turn = parse_response(body).unwrap();
        assert_eq!(turn.text, "searching");
        assert_eq!(turn.tool_calls[0].id, "toolu_2");
        assert_eq!(turn.usage.cached_input_tokens, 40);
        assert_eq!(turn.stop_reason.as_deref(), Some("tool_use"));
    }
}
