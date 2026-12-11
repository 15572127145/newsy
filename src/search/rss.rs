use std::collections::HashSet;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use feed_rs::model::Entry;
use futures::{StreamExt, stream};
use tokio::sync::Mutex;

use crate::config::FeedConfig;
use crate::util::{normalize_url, similar_title, truncate_chars};

use super::{SearchError, SearchHit, SearchProvider, SearchRequest, strip_tags};

struct Snapshot {
    at: Instant,
    hits: Vec<SearchHit>,
}

pub struct RssSearch {
    client: reqwest::Client,
    feeds: Vec<FeedConfig>,
    default_limit: usize,
    cache: Mutex<Option<Snapshot>>,
}

impl RssSearch {
    pub fn new(client: reqwest::Client, feeds: Vec<FeedConfig>, default_limit: usize) -> Self {
        Self {
            client,
            feeds,
            default_limit,
            cache: Mutex::new(None),
        }
    }

    async fn snapshot(&self, since: DateTime<Utc>) -> Vec<SearchHit> {
        {
            let cache = self.cache.lock().await;
            if let Some(snapshot) = cache.as_ref()
                && snapshot.at.elapsed() < Duration::from_secs(600)
            {
                return snapshot
                    .hits
                    .iter()
                    .filter(|hit| hit.published.map(|p| p >= since).unwrap_or(false))
                    .cloned()
                    .collect();
            }
        }

        let feeds = self.feeds.clone();
        let client = self.client.clone();
        let collected: Vec<Vec<SearchHit>> = stream::iter(feeds)
            .map(|feed| {
                let client = client.clone();
                async move {
                    match fetch_feed(&client, &feed, since).await {
                        Ok(hits) => hits,
                        Err(error) => {
                            tracing::warn!(feed = %feed.name, url = %feed.url, error = %error, "feed unavailable");
                            Vec::new()
                        }
                    }
                }
            })
            .buffer_unordered(6)
            .collect()
            .await;

        let mut hits: Vec<SearchHit> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        let mut seen_titles: Vec<String> = Vec::new();
        for batch in collected {
            for hit in batch {
                let key = normalize_url(&hit.url);
                if !seen.insert(key) {
                    continue;
                }
                if seen_titles
                    .iter()
                    .any(|title| similar_title(title, &hit.title))
                {
                    continue;
                }
                seen_titles.push(hit.title.clone());
                hits.push(hit);
            }
        }
        hits.sort_by_key(|hit| std::cmp::Reverse(hit.published));
        hits.truncate(400);
        *self.cache.lock().await = Some(Snapshot {
            at: Instant::now(),
            hits: hits.clone(),
        });
        hits
    }
}

#[async_trait]
impl SearchProvider for RssSearch {
    fn name(&self) -> &str {
        "rss"
    }

    async fn check(&self) -> Result<(), SearchError> {
        let feed = self
            .feeds
            .first()
            .ok_or_else(|| SearchError::Unavailable("no feeds configured".into()))?;
        let response = self
            .client
            .get(&feed.url)
            .header(
                "accept",
                "application/rss+xml, application/atom+xml, application/json, */*",
            )
            .send()
            .await?;
        let status = response.status();
        let bytes = response.bytes().await?;
        if !status.is_success() {
            return Err(SearchError::Api {
                status: status.as_u16(),
                message: feed.name.to_string(),
            });
        }
        let parsed = feed_rs::parser::parse(bytes.as_ref())
            .map_err(|error| SearchError::Decode(error.to_string()))?;
        if parsed.entries.is_empty() {
            return Err(SearchError::Decode(format!(
                "{} returned no entries",
                feed.name
            )));
        }
        Ok(())
    }

    async fn search(&self, request: SearchRequest) -> Result<Vec<SearchHit>, SearchError> {
        let hits = self.snapshot(request.since).await;
        let limit = request.limit.clamp(1, 50).min(self.default_limit.max(1));
        Ok(rank(hits, &request.query, limit))
    }
}

async fn fetch_feed(
    client: &reqwest::Client,
    feed: &FeedConfig,
    since: DateTime<Utc>,
) -> Result<Vec<SearchHit>, SearchError> {
    let mut last_error = None;
    for attempt in 0..2 {
        if attempt > 0 {
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        match client
            .get(&feed.url)
            .header(
                "accept",
                "application/rss+xml, application/atom+xml, application/json, */*",
            )
            .send()
            .await
        {
            Ok(response) => {
                let status = response.status();
                if !status.is_success() {
                    last_error = Some(SearchError::Api {
                        status: status.as_u16(),
                        message: feed.name.to_string(),
                    });
                    if status.as_u16() == 429 || status.is_server_error() {
                        continue;
                    }
                    break;
                }
                let bytes = response.bytes().await?;
                if bytes.len() > 5_000_000 {
                    last_error = Some(SearchError::Decode(format!(
                        "{} feed is too large",
                        feed.name
                    )));
                    break;
                }
                match feed_rs::parser::parse(bytes.as_ref()) {
                    Ok(parsed) => return Ok(parse_feed(&parsed, feed, since)),
                    Err(error) => {
                        last_error = Some(SearchError::Decode(format!("{}: {error}", feed.name)));
                        break;
                    }
                }
            }
            Err(error) => {
                last_error = Some(SearchError::Http(error));
            }
        }
    }
    Err(last_error.unwrap_or_else(|| SearchError::Decode("feed request failed".into())))
}

pub(crate) fn parse_feed(
    feed: &feed_rs::model::Feed,
    config: &FeedConfig,
    since: DateTime<Utc>,
) -> Vec<SearchHit> {
    let source = if config.name.is_empty() {
        feed.title
            .as_ref()
            .map(|title| title.content.clone())
            .unwrap_or_else(|| "feed".to_string())
    } else {
        config.name.clone()
    };
    feed.entries
        .iter()
        .filter_map(|entry| entry_to_hit(entry, &source, &config.category, since))
        .take(80)
        .collect()
}

fn entry_to_hit(
    entry: &Entry,
    source: &str,
    category: &str,
    since: DateTime<Utc>,
) -> Option<SearchHit> {
    let title = entry.title.as_ref()?.content.trim();
    if title.is_empty() {
        return None;
    }
    let url = pick_link(entry)?;
    let published = entry
        .published
        .as_ref()
        .or(entry.updated.as_ref())
        .and_then(|date| DateTime::from_timestamp(date.timestamp().as_second(), 0))?;
    if published < since {
        return None;
    }
    let raw_snippet = entry
        .summary
        .as_ref()
        .map(|text| text.content.as_str())
        .or_else(|| {
            entry
                .content
                .as_ref()
                .map(|content| content.body.as_deref().unwrap_or(""))
        })
        .unwrap_or("");
    let snippet = strip_tags(raw_snippet);
    let (snippet, _) = truncate_chars(&snippet, 400);
    Some(SearchHit {
        title: title.to_string(),
        url,
        snippet,
        published: Some(published),
        source: source.to_string(),
        category: category.to_string(),
    })
}

fn pick_link(entry: &Entry) -> Option<String> {
    let is_article = |link: &&feed_rs::model::Link| {
        link.rel.as_deref().is_none_or(|rel| rel == "alternate")
            && link
                .media_type
                .as_deref()
                .is_none_or(|kind| kind.contains("html"))
    };
    entry
        .links
        .iter()
        .find(is_article)
        .or_else(|| entry.links.first())
        .map(|link| link.href.clone())
        .filter(|href| href.starts_with("http://") || href.starts_with("https://"))
}

fn rank(hits: Vec<SearchHit>, query: &str, limit: usize) -> Vec<SearchHit> {
    let query = query.to_lowercase();
    let tokens: Vec<&str> = query
        .split_whitespace()
        .map(|token| token.trim_matches(|c: char| !c.is_alphanumeric()))
        .filter(|token| token.chars().count() > 2)
        .collect();
    let now = Utc::now();
    let mut scored: Vec<(f64, SearchHit)> = hits
        .into_iter()
        .map(|hit| {
            let title = hit.title.to_lowercase();
            let snippet = hit.snippet.to_lowercase();
            let mut score = 0.0;
            if !query.is_empty() && title.contains(&query) {
                score += 10.0;
            }
            for token in &tokens {
                if title.contains(token) {
                    score += 4.0;
                }
                if snippet.contains(token) {
                    score += 1.0;
                }
            }
            if let Some(published) = hit.published {
                let hours = (now - published).num_minutes() as f64 / 60.0;
                score += (24.0 - hours.max(0.0)).max(0.0) / 2.0;
            }
            (score, hit)
        })
        .collect();
    scored.sort_by(|a, b| {
        b.0.partial_cmp(&a.0)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| b.1.published.cmp(&a.1.published))
    });
    let mut out: Vec<SearchHit> = Vec::new();
    for (_, hit) in scored {
        if out
            .iter()
            .any(|existing| similar_title(&existing.title, &hit.title))
        {
            continue;
        }
        out.push(hit);
        if out.len() >= limit {
            break;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration as ChronoDuration;

    fn feed() -> FeedConfig {
        FeedConfig {
            name: "Test Feed".into(),
            url: "https://example.com/feed".into(),
            category: "world".into(),
        }
    }

    #[test]
    fn parses_recent_entries_only() {
        let xml = include_str!("../../tests/fixtures/news.xml");
        let parsed = feed_rs::parser::parse(xml.as_bytes()).unwrap();
        let since = DateTime::parse_from_rfc3339("2026-12-10T00:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let hits = parse_feed(&parsed, &feed(), since);
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].source, "Test Feed");
        assert!(hits.iter().all(|hit| hit.published.is_some()));
    }

    #[test]
    fn ranking_prefers_query_match() {
        let now = Utc::now();
        let hits = vec![
            SearchHit {
                title: "Cyclone hits the Maldives".into(),
                url: "https://e.com/1".into(),
                snippet: "weather".into(),
                published: Some(now),
                source: "A".into(),
                category: "world".into(),
            },
            SearchHit {
                title: "Australia budget promises rate relief".into(),
                url: "https://e.com/2".into(),
                snippet: "treasury".into(),
                published: Some(now - ChronoDuration::hours(6)),
                source: "B".into(),
                category: "business".into(),
            },
        ];
        let ranked = rank(hits, "australia budget", 2);
        assert_eq!(ranked[0].url, "https://e.com/2");
    }
}
