use async_trait::async_trait;
use chrono::{DateTime, NaiveDateTime, Utc};
use serde_json::Value;

use crate::util::{normalize_url, similar_title, truncate_chars};

use super::{SearchError, SearchHit, SearchProvider, SearchRequest};

const ENDPOINT: &str = "https://api.gdeltproject.org/api/v2/doc/doc";

pub struct GdeltSearch {
    client: reqwest::Client,
    default_limit: usize,
}

impl GdeltSearch {
    pub fn new(client: reqwest::Client, default_limit: usize) -> Self {
        Self {
            client,
            default_limit,
        }
    }
}

#[async_trait]
impl SearchProvider for GdeltSearch {
    fn name(&self) -> &str {
        "gdelt"
    }

    async fn check(&self) -> Result<(), SearchError> {
        let response = self
            .client
            .get(ENDPOINT)
            .query(&[
                ("query", "news"),
                ("mode", "artlist"),
                ("format", "json"),
                ("timespan", "1h"),
                ("maxrecords", "1"),
            ])
            .send()
            .await?;
        let status = response.status();
        let body = response.text().await?;
        if !status.is_success() {
            return Err(SearchError::Api {
                status: status.as_u16(),
                message: gdelt_error(&body),
            });
        }
        parse_articles(&body, Utc::now() - chrono::Duration::hours(2), 1)
            .map(|_| ())
            .map_err(|error| SearchError::Decode(error.to_string()))
    }

    async fn search(&self, request: SearchRequest) -> Result<Vec<SearchHit>, SearchError> {
        let query = sanitize_query(&request.query);
        let limit = request.limit.clamp(1, 50).min(self.default_limit.max(1));
        let maxrecords = (limit * 3).clamp(10, 250).to_string();
        let response = self
            .client
            .get(ENDPOINT)
            .query(&[
                ("query", query.as_str()),
                ("mode", "artlist"),
                ("format", "json"),
                ("timespan", "24h"),
                ("sort", "hybridrel"),
                ("maxrecords", maxrecords.as_str()),
            ])
            .send()
            .await?;
        let status = response.status();
        let body = response.text().await?;
        if !status.is_success() {
            return Err(SearchError::Api {
                status: status.as_u16(),
                message: gdelt_error(&body),
            });
        }
        let mut hits = parse_articles(&body, request.since, limit.saturating_mul(3))
            .map_err(|error| SearchError::Decode(error.to_string()))?;
        let mut out: Vec<SearchHit> = Vec::new();
        for hit in hits.drain(..) {
            if out.iter().any(|existing| {
                normalize_url(&existing.url) == normalize_url(&hit.url)
                    || similar_title(&existing.title, &hit.title)
            }) {
                continue;
            }
            out.push(hit);
            if out.len() >= limit {
                break;
            }
        }
        Ok(out)
    }
}

fn sanitize_query(query: &str) -> String {
    let cleaned = query
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .filter(|ch| !ch.is_control())
        .collect::<String>();
    let (cleaned, _) = truncate_chars(&cleaned, 240);
    if cleaned.is_empty() {
        "news".to_string()
    } else {
        cleaned
    }
}

pub(crate) fn parse_articles(
    body: &str,
    since: DateTime<Utc>,
    limit: usize,
) -> anyhow::Result<Vec<SearchHit>> {
    let value: Value = serde_json::from_str(body)?;
    let articles = value
        .get("articles")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut out = Vec::new();
    for article in articles {
        let url = article.get("url").and_then(Value::as_str).unwrap_or("");
        let title = article.get("title").and_then(Value::as_str).unwrap_or("");
        if url.is_empty() || title.is_empty() {
            continue;
        }
        let published = article
            .get("seendate")
            .and_then(Value::as_str)
            .and_then(parse_seendate);
        if let Some(published) = published
            && published < since
        {
            continue;
        }
        let source = article
            .get("domain")
            .and_then(Value::as_str)
            .unwrap_or("gdelt")
            .to_string();
        let country = article
            .get("sourcecountry")
            .and_then(Value::as_str)
            .unwrap_or("");
        let snippet = format!("{source} {country}").trim().to_string();
        out.push(SearchHit {
            title: title.to_string(),
            url: url.to_string(),
            snippet,
            published,
            source,
            category: "world".to_string(),
        });
        if out.len() >= limit {
            break;
        }
    }
    Ok(out)
}

fn parse_seendate(raw: &str) -> Option<DateTime<Utc>> {
    NaiveDateTime::parse_from_str(raw.trim(), "%Y%m%dT%H%M%SZ")
        .ok()
        .map(|naive| DateTime::from_naive_utc_and_offset(naive, Utc))
}

fn gdelt_error(body: &str) -> String {
    body.chars().take(300).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_gdelt_json() {
        let body = r#"{"articles":[
            {"url":"https://example.com/a","title":"Australia budget","seendate":"20261211T070000Z","domain":"example.com","sourcecountry":"Australia"},
            {"url":"https://example.com/b","title":"Old story","seendate":"20200101T000000Z","domain":"example.com","sourcecountry":"Australia"}
        ]}"#;
        let since = Utc::now() - chrono::Duration::days(2);
        let hits = parse_articles(body, since, 10).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].source, "example.com");
    }

    #[test]
    fn sanitizes_query() {
        assert_eq!(sanitize_query("  a\n\tb  "), "a b");
        assert_eq!(sanitize_query("   "), "news");
    }
}
