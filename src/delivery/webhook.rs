use async_trait::async_trait;
use chrono::Utc;
use serde_json::json;

use super::{DeliveryChannel, DeliveryError, DeliveryReceipt, DeliveryRequest};
use crate::report::extract_stories;
use crate::store::{DeliveryInsert, Store};

pub struct WebhookChannel {
    url: String,
    store: Store,
    client: reqwest::Client,
}

impl WebhookChannel {
    pub fn new(url: &str, store: Store) -> Result<Self, DeliveryError> {
        if !url.starts_with("http://") && !url.starts_with("https://") {
            return Err(DeliveryError::Config("webhook URL must be http(s)".into()));
        }
        let client = reqwest::Client::builder()
            .user_agent(concat!("newsy/", env!("CARGO_PKG_VERSION")))
            .timeout(std::time::Duration::from_secs(20))
            .build()
            .map_err(|error| DeliveryError::Config(error.to_string()))?;
        Ok(Self {
            url: url.to_string(),
            store,
            client,
        })
    }
}

pub fn payload(report_id: i64, markdown: &str) -> serde_json::Value {
    let stories: Vec<serde_json::Value> = extract_stories(markdown)
        .into_iter()
        .map(|story| json!({"title": story.title, "url": story.url}))
        .collect();
    json!({
        "source": "newsy",
        "report_id": report_id,
        "generated_at": Utc::now().to_rfc3339(),
        "markdown": markdown,
        "stories": stories,
    })
}

#[async_trait]
impl DeliveryChannel for WebhookChannel {
    fn id(&self) -> &str {
        "webhook"
    }

    async fn deliver(
        &self,
        request: &DeliveryRequest,
    ) -> Result<Vec<DeliveryReceipt>, DeliveryError> {
        let response = self
            .client
            .post(&self.url)
            .json(&payload(request.report_id, &request.markdown))
            .send()
            .await
            .map_err(|error| DeliveryError::Failed(error.to_string()))?;
        let status = response.status();
        if !status.is_success() {
            let body = response.text().await.unwrap_or_default();
            return Err(DeliveryError::Failed(format!(
                "webhook returned {status}: {}",
                body.chars().take(200).collect::<String>()
            )));
        }
        self.store
            .record_delivery(&DeliveryInsert {
                report_id: request.report_id,
                channel: "webhook".into(),
                chat_id: None,
                message_id: None,
                chunk_index: 0,
                excerpt: "structured report".into(),
                status: "sent".into(),
            })
            .await
            .map_err(|error| DeliveryError::Failed(error.to_string()))?;
        Ok(vec![DeliveryReceipt {
            channel: "webhook".into(),
            chat_id: None,
            message_id: None,
            chunk_index: 0,
            excerpt: "structured report".into(),
        }])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn payload_contains_stories() {
        let md = "## Top\n### [A story](https://example.com/a)\nText";
        let value = payload(7, md);
        assert_eq!(value["report_id"], 7);
        assert_eq!(value["stories"][0]["title"], "A story");
        assert_eq!(value["stories"][0]["url"], "https://example.com/a");
    }
}
