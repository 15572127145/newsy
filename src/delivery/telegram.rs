use async_trait::async_trait;
use teloxide::payloads::SendMessageSetters;
use teloxide::prelude::*;
use teloxide::types::{ChatId, LinkPreviewOptions, ParseMode};

use super::{DeliveryChannel, DeliveryError, DeliveryReceipt, DeliveryRequest};
use crate::report::{markdown_to_telegram_html, split_message, utf16_len};
use crate::store::{DeliveryInsert, Store};
use crate::util::truncate_chars;

const CHUNK_UTF16: usize = 3400;

fn no_preview() -> LinkPreviewOptions {
    LinkPreviewOptions {
        is_disabled: true,
        url: None,
        prefer_small_media: false,
        prefer_large_media: false,
        show_above_text: false,
    }
}

pub struct TelegramChannel {
    bot: Bot,
    chat_id: i64,
    store: Store,
}

impl TelegramChannel {
    pub fn new(token: &str, chat_id: i64, store: Store) -> Result<Self, DeliveryError> {
        if token.trim().is_empty() {
            return Err(DeliveryError::Config("Telegram bot token is empty".into()));
        }
        Ok(Self {
            bot: Bot::new(token),
            chat_id,
            store,
        })
    }

    async fn send_chunk(
        &self,
        text: &str,
        html: bool,
    ) -> Result<teloxide::types::Message, DeliveryError> {
        let mut request = self.bot.send_message(ChatId(self.chat_id), text);
        if html {
            request = request
                .parse_mode(ParseMode::Html)
                .link_preview_options(no_preview());
        } else {
            request = request.link_preview_options(no_preview());
        }
        request
            .await
            .map_err(|error| DeliveryError::Failed(error.to_string()))
    }
}

#[async_trait]
impl DeliveryChannel for TelegramChannel {
    fn id(&self) -> &str {
        "telegram"
    }

    async fn deliver(
        &self,
        request: &DeliveryRequest,
    ) -> Result<Vec<DeliveryReceipt>, DeliveryError> {
        let markdown = request.markdown.trim();
        if markdown.is_empty() {
            return Err(DeliveryError::Failed("report is empty".into()));
        }
        let chunks = split_message(markdown, CHUNK_UTF16);
        let mut receipts = Vec::new();
        let mut sent_any = false;

        for (index, chunk) in chunks.iter().enumerate() {
            let html = markdown_to_telegram_html(chunk);
            let use_html = utf16_len(&html) <= 4096;
            let sent = if use_html {
                match self.send_chunk(&html, true).await {
                    Ok(message) => Ok(message),
                    Err(_) => self.send_chunk(chunk, false).await,
                }
            } else {
                self.send_chunk(chunk, false).await
            };
            let message = sent
                .map_err(|error| DeliveryError::Failed(format!("chunk {}: {error}", index + 1)))?;
            sent_any = true;
            let (excerpt, _) = truncate_chars(chunk, 800);
            if let Err(error) = self
                .store
                .record_delivery(&DeliveryInsert {
                    report_id: request.report_id,
                    channel: "telegram".into(),
                    chat_id: Some(self.chat_id),
                    message_id: Some(message.id.0 as i64),
                    chunk_index: index,
                    excerpt,
                    status: "sent".into(),
                })
                .await
            {
                tracing::warn!(error = %error, "could not record delivery mapping");
            }
            receipts.push(DeliveryReceipt {
                channel: "telegram".into(),
                chat_id: Some(self.chat_id),
                message_id: Some(message.id.0 as i64),
                chunk_index: index,
                excerpt: chunk.chars().take(200).collect(),
            });
        }

        if !sent_any {
            return Err(DeliveryError::Failed("nothing was sent".into()));
        }
        if let Err(error) = self
            .store
            .record_delivery(&DeliveryInsert {
                report_id: request.report_id,
                channel: "telegram".into(),
                chat_id: Some(self.chat_id),
                message_id: None,
                chunk_index: chunks.len(),
                excerpt: "delivery complete".into(),
                status: "complete".into(),
            })
            .await
        {
            tracing::warn!(error = %error, "could not record delivery completion");
        }
        Ok(receipts)
    }
}

pub async fn send_notice(bot: &Bot, chat_id: i64, text: &str) {
    if let Err(error) = bot.send_message(ChatId(chat_id), text).await {
        tracing::warn!(error = %error, "could not send Telegram notice");
    }
}

pub async fn send_plain_chunks(bot: &Bot, chat_id: i64, text: &str) -> Result<(), DeliveryError> {
    for chunk in split_message(text, CHUNK_UTF16) {
        bot.send_message(ChatId(chat_id), chunk)
            .link_preview_options(no_preview())
            .await
            .map_err(|error| DeliveryError::Failed(error.to_string()))?;
    }
    Ok(())
}

/// Send user-facing markdown (follow-up answers) with HTML formatting and a
/// plain-text fallback, without storing a report mapping.
pub async fn send_markdown(bot: &Bot, chat_id: i64, text: &str) -> Result<(), DeliveryError> {
    for chunk in split_message(text, CHUNK_UTF16) {
        let html = markdown_to_telegram_html(&chunk);
        let sent = if utf16_len(&html) <= 4096 {
            match bot
                .send_message(ChatId(chat_id), &html)
                .parse_mode(ParseMode::Html)
                .link_preview_options(no_preview())
                .await
            {
                Ok(_) => Ok(()),
                Err(_) => send_plain_chunks(bot, chat_id, &chunk).await,
            }
        } else {
            send_plain_chunks(bot, chat_id, &chunk).await
        };
        sent?;
    }
    Ok(())
}
