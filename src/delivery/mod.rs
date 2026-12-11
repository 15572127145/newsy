use anyhow::Result;
use async_trait::async_trait;

use crate::config::Settings;
use crate::store::Store;

pub mod telegram;
pub mod webhook;

#[derive(Clone, Debug)]
pub struct DeliveryRequest {
    pub report_id: i64,
    pub markdown: String,
}

#[derive(Clone, Debug)]
pub struct DeliveryReceipt {
    pub channel: String,
    pub chat_id: Option<i64>,
    pub message_id: Option<i64>,
    pub chunk_index: usize,
    pub excerpt: String,
}

#[derive(Debug, thiserror::Error)]
pub enum DeliveryError {
    #[error("{0}")]
    Config(String),
    #[error("delivery failed: {0}")]
    Failed(String),
}

#[async_trait]
pub trait DeliveryChannel: Send + Sync {
    fn id(&self) -> &str;
    async fn deliver(
        &self,
        request: &DeliveryRequest,
    ) -> Result<Vec<DeliveryReceipt>, DeliveryError>;
}

/// Telegram is the control surface, so a report run is only successful if it
/// reaches Telegram. Optional channels report failures in the log but do not
/// roll back a delivered briefing.
pub async fn deliver_settings(
    settings: &Settings,
    store: &Store,
    report_id: i64,
    markdown: &str,
) -> Result<Vec<DeliveryReceipt>> {
    let chat_id = settings
        .paired_chat()
        .ok_or_else(|| anyhow::anyhow!("no paired Telegram chat; run `newsy setup`"))?;
    let token = settings.telegram_token()?;
    let telegram = telegram::TelegramChannel::new(token, chat_id, store.clone())?;
    let request = DeliveryRequest {
        report_id,
        markdown: markdown.to_string(),
    };
    let receipts = telegram.deliver(&request).await?;

    if settings.config.delivery.webhook.enabled {
        match settings.secrets.webhook.url.as_deref() {
            Some(url) => {
                let channel = webhook::WebhookChannel::new(url, store.clone())?;
                if let Err(error) = channel.deliver(&request).await {
                    tracing::warn!(error = %error, "webhook delivery failed");
                }
            }
            None => tracing::warn!("webhook delivery is enabled but no URL is configured"),
        }
    }
    Ok(receipts)
}
