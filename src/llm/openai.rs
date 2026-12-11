use async_trait::async_trait;
use serde_json::{Map, Value, json};

use super::{
    LlmError, LlmProvider, LlmRequest, LlmTurn, Message, Role, ToolCall, Usage, error_message,
    http_client, value_as_string,
};

pub struct OpenAiProvider {
    name: String,
    base_url: String,
    model: String,
    api_key: String,
    disable_deepseek_thinking: bool,
    client: reqwest::Client,
}

impl OpenAiProvider {
    pub fn new(
        name: &str,
        base_url: &str,
        model: &str,
        api_key: &str,
        thinking: Option<&str>,
    ) -> Result<Self, LlmError> {
        if model.trim().is_empty() {
            return Err(LlmError::Config("model cannot be empty".into()));
        }
        let is_deepseek = base_url.contains("deepseek.com");
        Ok(Self {
            name: name.to_string(),
            base_url: base_url.trim_end_matches('/').to_string(),
            model: model.to_string(),
            api_key: api_key.to_string(),
            disable_deepseek_thinking: is_deepseek && thinking == Some("disabled"),
            client: http_client()?,
        })
    }

    fn endpoint(&self) -> String {
        if self.base_url.ends_with("/chat/completions") {
            self.base_url.clone()
        } else {
            format!("{}/chat/completions", self.base_url)
        }
    }
}

#[async_trait]
impl LlmProvider for OpenAiProvider {
    fn name(&self) -> &str {
        &self.name
    }

    fn model(&self) -> &str {
        &self.model
    }

    async fn complete(&self, request: LlmRequest) -> Result<LlmTurn, LlmError> {
        let payload = build_payload(&request, self.disable_deepseek_thinking);
        let response = self
            .client
            .post(self.endpoint())
            .bearer_auth(&self.api_key)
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

pub(crate) fn build_payload(request: &LlmRequest, disable_deepseek_thinking: bool) -> Value {
    let messages: Vec<Value> = request
        .messages
        .iter()
        .map(|message| match message.role {
            Role::System | Role::User => {
                json!({"role": if message.role == Role::System {"system"} else {"user"}, "content": message.content})
            }
            Role::Assistant => {
                let mut object = Map::new();
                object.insert("role".to_string(), Value::String("assistant".into()));
                if message.content.is_empty() {
                    object.insert("content".to_string(), Value::Null);
                } else {
                    object.insert("content".to_string(), Value::String(message.content.clone()));
                }
                if !message.tool_calls.is_empty() {
                    let calls: Vec<Value> = message
                        .tool_calls
                        .iter()
                        .map(|call| {
                            json!({
                                "id": call.id,
                                "type": "function",
                                "function": {
                                    "name": call.name,
                                    "arguments": serde_json::to_string(&call.arguments).unwrap_or_else(|_| "{}".into())
                                }
                            })
                        })
                        .collect();
                    object.insert("tool_calls".to_string(), Value::Array(calls));
                }
                if let Some(reasoning) = message
                    .replay
                    .as_ref()
                    .and_then(|value| value.get("reasoning_content"))
                    .filter(|value| !value.is_null())
                {
                    object.insert("reasoning_content".to_string(), reasoning.clone());
                }
                Value::Object(object)
            }
            Role::Tool => json!({
                "role": "tool",
                "tool_call_id": message.tool_call_id.clone().unwrap_or_default(),
                "content": message.content,
            }),
        })
        .collect();

    let tools: Vec<Value> = request
        .tools
        .iter()
        .map(|tool| {
            json!({
                "type": "function",
                "function": {
                    "name": tool.name,
                    "description": tool.description,
                    "parameters": tool.parameters,
                }
            })
        })
        .collect();

    let mut body = json!({
        "model": request.model,
        "messages": messages,
        "max_tokens": request.max_output_tokens,
        "stream": false,
    });
    if !tools.is_empty() {
        body["tools"] = Value::Array(tools);
        body["tool_choice"] = Value::String("auto".into());
    }
    if let Some(temperature) = request.temperature {
        body["temperature"] = json!(temperature);
    }
    if disable_deepseek_thinking {
        body["thinking"] = json!({"type": "disabled"});
    }
    body
}

pub(crate) fn parse_response(body: &str) -> Result<LlmTurn, LlmError> {
    let value: Value =
        serde_json::from_str(body).map_err(|e| LlmError::Decode(format!("{e}: {body}")))?;
    let choice = value
        .pointer("/choices/0")
        .ok_or_else(|| LlmError::Decode("missing choices[0]".into()))?;
    let message = choice
        .get("message")
        .ok_or_else(|| LlmError::Decode("missing choices[0].message".into()))?;
    let text = value_as_string(message.get("content"));
    let mut tool_calls = Vec::new();
    if let Some(calls) = message.get("tool_calls").and_then(Value::as_array) {
        for (index, call) in calls.iter().enumerate() {
            let function = call.get("function").unwrap_or(&Value::Null);
            let name = function
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("unknown")
                .to_string();
            let arguments = parse_arguments(function.get("arguments"));
            let id = call
                .get("id")
                .and_then(Value::as_str)
                .map(ToString::to_string)
                .unwrap_or_else(|| format!("call_{index}"));
            tool_calls.push(ToolCall {
                id,
                name,
                arguments,
            });
        }
    }
    let usage = Usage {
        input_tokens: value
            .pointer("/usage/prompt_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0),
        output_tokens: value
            .pointer("/usage/completion_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0),
        cached_input_tokens: value
            .pointer("/usage/prompt_tokens_details/cached_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0),
    };
    Ok(LlmTurn {
        text,
        tool_calls,
        usage,
        stop_reason: choice
            .get("finish_reason")
            .and_then(Value::as_str)
            .map(ToString::to_string),
        replay: Some(message.clone()),
    })
}

fn parse_arguments(value: Option<&Value>) -> Value {
    match value {
        Some(Value::String(raw)) => {
            serde_json::from_str(raw).unwrap_or_else(|_| json!({"_raw": raw}))
        }
        Some(Value::Object(_)) => value.cloned().unwrap_or_else(|| json!({})),
        Some(other) if !other.is_null() => json!({"_raw": other}),
        _ => json!({}),
    }
}

#[allow(dead_code)]
fn _assert_message_send(_: Message) {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::{ToolSpec, estimate_request_tokens};

    fn request() -> LlmRequest {
        LlmRequest {
            model: "deepseek-flash".into(),
            messages: vec![
                Message::system("rules"),
                Message::user("find news"),
                Message::assistant(
                    "",
                    vec![ToolCall {
                        id: "call_1".into(),
                        name: "web_search".into(),
                        arguments: json!({"query": "australia"}),
                    }],
                    Some(json!({"reasoning_content": "thinking"})),
                ),
                Message::tool("web_search", "call_1", "{\"results\":[]}"),
            ],
            tools: vec![ToolSpec {
                name: "web_search".into(),
                description: "search".into(),
                parameters: json!({"type": "object"}),
            }],
            max_output_tokens: 1000,
            temperature: Some(0.2),
        }
    }

    #[test]
    fn payload_keeps_reasoning_and_tools() {
        let payload = build_payload(&request(), true);
        assert_eq!(payload["messages"][2]["reasoning_content"], "thinking");
        assert_eq!(payload["messages"][3]["role"], "tool");
        assert_eq!(payload["tools"][0]["function"]["name"], "web_search");
        assert_eq!(payload["thinking"]["type"], "disabled");
        assert!(estimate_request_tokens(&request()) > 0);
    }

    #[test]
    fn parses_tool_call_and_usage() {
        let body = r#"{
            "choices":[{"message":{"content":null,"tool_calls":[
                {"id":"call_9","type":"function","function":{"name":"fetch_page","arguments":"{\"url\":\"https://example.com\"}"}}
            ]},"finish_reason":"tool_calls"}],
            "usage":{"prompt_tokens":120,"completion_tokens":30,"prompt_tokens_details":{"cached_tokens":100}}
        }"#;
        let turn = parse_response(body).unwrap();
        assert_eq!(turn.tool_calls[0].name, "fetch_page");
        assert_eq!(turn.tool_calls[0].arguments["url"], "https://example.com");
        assert_eq!(turn.usage.input_tokens, 120);
        assert_eq!(turn.usage.cached_input_tokens, 100);
    }

    #[test]
    fn tolerates_object_arguments_and_text_parts() {
        let body = r#"{"choices":[{"message":{"content":[{"type":"text","text":"hello"}],
            "tool_calls":[{"function":{"name":"web_search","arguments":{"query":"x"}}}]}}]}"#;
        let turn = parse_response(body).unwrap();
        assert_eq!(turn.text, "hello");
        assert_eq!(turn.tool_calls[0].arguments["query"], "x");
    }
}
