use std::sync::Arc;

use anyhow::Result;
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::config::Settings;

pub mod gdelt;
pub mod rss;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SearchHit {
    pub title: String,
    pub url: String,
    pub snippet: String,
    pub published: Option<DateTime<Utc>>,
    pub source: String,
    pub category: String,
}

#[derive(Clone, Debug)]
pub struct SearchRequest {
    pub query: String,
    pub limit: usize,
    pub since: DateTime<Utc>,
}

#[derive(Debug, thiserror::Error)]
pub enum SearchError {
    #[error("search request failed: {0}")]
    Http(#[from] reqwest::Error),
    #[error("search provider returned {status}: {message}")]
    Api { status: u16, message: String },
    #[error("could not parse search results: {0}")]
    Decode(String),
    #[error("search is not available: {0}")]
    Unavailable(String),
}

#[async_trait]
pub trait SearchProvider: Send + Sync {
    fn name(&self) -> &str;
    async fn check(&self) -> Result<(), SearchError>;
    async fn search(&self, request: SearchRequest) -> Result<Vec<SearchHit>, SearchError>;
}

pub fn build(settings: &Settings) -> Result<Arc<dyn SearchProvider>> {
    let cfg = &settings.config.search;
    let provider = cfg.provider.to_ascii_lowercase();
    let client = reqwest::Client::builder()
        .user_agent(concat!(
            "newsy/",
            env!("CARGO_PKG_VERSION"),
            " (+https://github.com/15572127145/newsy)"
        ))
        .timeout(std::time::Duration::from_secs(15))
        .build()?;

    let rss = || {
        Arc::new(rss::RssSearch::new(
            client.clone(),
            cfg.feeds.clone(),
            cfg.max_results,
        ))
    };
    let gdelt = || Arc::new(gdelt::GdeltSearch::new(client.clone(), cfg.max_results));

    let provider: Arc<dyn SearchProvider> = match provider.as_str() {
        "feeds" | "rss" => rss(),
        "gdelt" => gdelt(),
        "rss+gdelt" | "both" => Arc::new(CompositeSearch {
            rss: rss(),
            gdelt: gdelt(),
        }),
        other => anyhow::bail!("unknown search provider: {other}"),
    };
    Ok(provider)
}

struct CompositeSearch {
    rss: Arc<dyn SearchProvider>,
    gdelt: Arc<dyn SearchProvider>,
}

#[async_trait]
impl SearchProvider for CompositeSearch {
    fn name(&self) -> &str {
        "rss+gdelt"
    }

    async fn check(&self) -> Result<(), SearchError> {
        let (rss, gdelt) = tokio::join!(self.rss.check(), self.gdelt.check());
        rss?;
        gdelt
    }

    async fn search(&self, request: SearchRequest) -> Result<Vec<SearchHit>, SearchError> {
        let (rss_result, gdelt_result) = tokio::join!(
            self.rss.search(request.clone()),
            self.gdelt.search(request.clone())
        );
        let mut hits = Vec::new();
        let mut errors = Vec::new();
        match rss_result {
            Ok(found) => hits.extend(found),
            Err(error) => errors.push(format!("rss: {error}")),
        }
        match gdelt_result {
            Ok(found) => hits.extend(found),
            Err(error) => errors.push(format!("gdelt: {error}")),
        }
        if hits.is_empty() && !errors.is_empty() {
            return Err(SearchError::Unavailable(errors.join("; ")));
        }
        let mut deduped: Vec<SearchHit> = Vec::new();
        'outer: for hit in hits {
            for existing in &deduped {
                if crate::util::normalize_url(&existing.url) == crate::util::normalize_url(&hit.url)
                    || crate::util::similar_title(&existing.title, &hit.title)
                {
                    continue 'outer;
                }
            }
            deduped.push(hit);
        }
        deduped.truncate(request.limit);
        Ok(deduped)
    }
}

pub(crate) fn strip_tags(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut in_tag = false;
    for ch in html.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => {
                in_tag = false;
                out.push(' ');
            }
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    let decoded = html_escape::decode_html_entities(&out).into_owned();
    crate::util::normalize_whitespace(&decoded)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_markup_and_entities() {
        assert_eq!(
            strip_tags("<p>Hello <b>world</b> &amp; friends</p>"),
            "Hello world & friends"
        );
    }
}
