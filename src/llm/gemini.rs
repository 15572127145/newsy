use async_trait::async_trait;
use serde_json::{Value, json};

use super::{
    LlmError, LlmProvider, LlmRequest, LlmTurn, Role, ToolCall, Usage, error_message, http_client,
};

pub struct GeminiProvider {
    base_url: String,
    model: String,
    api_key: String,
    client: reqwest::Client,
}

impl GeminiProvider {
    pub fn new(base_url: &str, model: &str, api_key: &str) -> Result<Self, LlmError> {
        if model.trim().is_empty() {
            return Err(LlmError::Config("model cannot be empty".into()));
        }
        Ok(Self {
            base_url: base_url.trim_end_matches('/').to_string(),
            model: model.trim_start_matches("models/").to_string(),
            api_key: api_key.to_string(),
            client: http_client()?,
        })
    }

    fn endpoint(&self) -> String {
        if self.base_url.ends_with(":generateContent") {
            self.base_url.clone()
        } else {
            format!(
                "{}/v1beta/models/{}:generateContent",
                self.base_url, self.model
            )
        }
    }
}

#[async_trait]
impl LlmProvider for GeminiProvider {
    fn name(&self) -> &str {
        "gemini"
    }

    fn model(&self) -> &str {
        &self.model
    }

    async fn complete(&self, request: LlmRequest) -> Result<LlmTurn, LlmError> {
        let payload = build_payload(&request);
        let response = self
            .client
            .post(self.endpoint())
            .header("x-goog-api-key", &self.api_key)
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

    let mut contents: Vec<Value> = Vec::new();
    let mut index = 0;
    while index < request.messages.len() {
        let message = &request.messages[index];
        match message.role {
            Role::System => index += 1,
            Role::User => {
                contents.push(json!({
                    "role": "user",
                    "parts": [{"text": message.content}]
                }));
                index += 1;
            }
            Role::Assistant => {
                let mut parts = Vec::new();
                if !message.content.trim().is_empty() {
                    parts.push(json!({"text": message.content}));
                }
                for call in &message.tool_calls {
                    parts.push(json!({
                        "functionCall": {"name": call.name, "args": call.arguments}
                    }));
                }
                if parts.is_empty() {
                    parts.push(json!({"text": "(no content)"}));
                }
                contents.push(json!({"role": "model", "parts": parts}));
                index += 1;
            }
            Role::Tool => {
                let mut parts = Vec::new();
                while index < request.messages.len() && request.messages[index].role == Role::Tool {
                    let tool = &request.messages[index];
                    parts.push(json!({
                        "functionResponse": {
                            "name": tool.name.clone().unwrap_or_else(|| "tool".into()),
                            "response": {"content": tool.content}
                        }
                    }));
                    index += 1;
                }
                contents.push(json!({"role": "user", "parts": parts}));
            }
        }
    }

    let declarations: Vec<Value> = request
        .tools
        .iter()
        .map(|tool| {
            json!({
                "name": tool.name,
                "description": tool.description,
                "parameters": tool.parameters,
            })
        })
        .collect();

    let mut body = json!({"contents": contents});
    if !system.is_empty() {
        body["systemInstruction"] = json!({"parts": [{"text": system}]});
    }
    if !declarations.is_empty() {
        body["tools"] = json!([{"functionDeclarations": declarations}]);
    }
    let mut generation = json!({"maxOutputTokens": request.max_output_tokens});
    if let Some(temperature) = request.temperature {
        generation["temperature"] = json!(temperature);
    }
    body["generationConfig"] = generation;
    body
}

pub(crate) fn parse_response(body: &str) -> Result<LlmTurn, LlmError> {
    let value: Value =
        serde_json::from_str(body).map_err(|e| LlmError::Decode(format!("{e}: {body}")))?;
    if let Some(reason) = value
        .pointer("/promptFeedback/blockReason")
        .and_then(Value::as_str)
    {
        return Err(LlmError::Decode(format!("prompt blocked: {reason}")));
    }
    let candidate = value
        .pointer("/candidates/0")
        .ok_or_else(|| LlmError::Decode("missing candidates[0]".into()))?;
    let parts = candidate
        .pointer("/content/parts")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut text = String::new();
    let mut tool_calls: Vec<ToolCall> = Vec::new();
    for (index, part) in parts.iter().enumerate() {
        if let Some(chunk) = part.get("text").and_then(Value::as_str) {
            text.push_str(chunk);
        }
        if let Some(call) = part.get("functionCall") {
            tool_calls.push(ToolCall {
                id: format!("gemini_call_{index}"),
                name: call
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown")
                    .to_string(),
                arguments: call.get("args").cloned().unwrap_or_else(|| json!({})),
            });
        }
    }
    let usage = Usage {
        input_tokens: value
            .pointer("/usageMetadata/promptTokenCount")
            .and_then(Value::as_u64)
            .unwrap_or(0),
        output_tokens: value
            .pointer("/usageMetadata/candidatesTokenCount")
            .and_then(Value::as_u64)
            .unwrap_or(0),
        cached_input_tokens: value
            .pointer("/usageMetadata/cachedContentTokenCount")
            .and_then(Value::as_u64)
            .unwrap_or(0),
    };
    Ok(LlmTurn {
        text,
        tool_calls,
        usage,
        stop_reason: candidate
            .get("finishReason")
            .and_then(Value::as_str)
            .map(ToString::to_string),
        replay: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::{Message, ToolSpec};

    #[test]
    fn payload_uses_roles_and_function_declarations() {
        let request = LlmRequest {
            model: "gemini-test".into(),
            messages: vec![
                Message::system("rules"),
                Message::user("question"),
                Message::assistant(
                    "",
                    vec![ToolCall {
                        id: "gemini_call_0".into(),
                        name: "web_search".into(),
                        arguments: json!({"query": "q"}),
                    }],
                    None,
                ),
                Message::tool("web_search", "gemini_call_0", "{\"results\":[]}"),
            ],
            tools: vec![ToolSpec {
                name: "web_search".into(),
                description: "search".into(),
                parameters: json!({"type": "object"}),
            }],
            max_output_tokens: 500,
            temperature: Some(0.1),
        };
        let payload = build_payload(&request);
        assert_eq!(payload["systemInstruction"]["parts"][0]["text"], "rules");
        assert_eq!(
            payload["contents"][1]["parts"][0]["functionCall"]["name"],
            "web_search"
        );
        assert_eq!(
            payload["contents"][2]["parts"][0]["functionResponse"]["name"],
            "web_search"
        );
        assert_eq!(
            payload["tools"][0]["functionDeclarations"][0]["name"],
            "web_search"
        );
    }

    #[test]
    fn parses_parts_and_usage() {
        let body = r#"{
            "candidates":[{"content":{"parts":[
                {"text":"checking"},
                {"functionCall":{"name":"fetch_page","args":{"url":"https://e.com"}}}
            ]},"finishReason":"STOP"}],
            "usageMetadata":{"promptTokenCount":77,"candidatesTokenCount":9}
        }"#;
        let turn = parse_response(body).unwrap();
        assert_eq!(turn.text, "checking");
        assert_eq!(turn.tool_calls[0].name, "fetch_page");
        assert_eq!(turn.usage.input_tokens, 77);
    }
}
