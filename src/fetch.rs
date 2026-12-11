use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures::{StreamExt, stream};
use readabilityrs::{Readability, ReadabilityOptions};
use tokio::sync::Mutex;
use url::Url;

use crate::util::{normalize_whitespace, parse_datetime, truncate_chars};

#[derive(Clone, Debug)]
pub struct FetchLimits {
    pub concurrency: usize,
    pub timeout: Duration,
    pub max_chars: usize,
    pub per_domain_delay: Duration,
    pub max_bytes: usize,
}

#[derive(Clone, Debug)]
pub struct FetchedPage {
    pub url: String,
    pub final_url: String,
    pub title: String,
    pub text: String,
    pub site: String,
    pub byline: Option<String>,
    pub published: Option<chrono::DateTime<chrono::Utc>>,
    pub truncated: bool,
    pub word_count: usize,
}

#[derive(Debug, thiserror::Error)]
pub enum FetchError {
    #[error("invalid URL: {0}")]
    InvalidUrl(String),
    #[error("refusing to fetch non-public address: {0}")]
    Blocked(String),
    #[error("fetch failed: {0}")]
    Http(#[from] reqwest::Error),
    #[error("fetch returned HTTP {status} for {url}")]
    Status { status: u16, url: String },
    #[error("page is larger than the configured limit")]
    TooLarge,
    #[error("unsupported content type: {0}")]
    Unsupported(String),
    #[error("no readable article text found")]
    NoArticle,
}

type PageSlot = Arc<Mutex<Option<FetchedPage>>>;
type PageCache = Arc<Mutex<HashMap<String, PageSlot>>>;

#[derive(Clone)]
pub struct Fetcher {
    client: reqwest::Client,
    limits: FetchLimits,
    cache: PageCache,
    domain_slots: Arc<Mutex<HashMap<String, Instant>>>,
}

impl Fetcher {
    pub fn new(limits: FetchLimits) -> anyhow::Result<Self> {
        let client = reqwest::Client::builder()
            .user_agent(concat!(
                "newsy/",
                env!("CARGO_PKG_VERSION"),
                " (+https://github.com/15572127145/newsy)"
            ))
            .redirect(reqwest::redirect::Policy::none())
            .timeout(limits.timeout)
            .connect_timeout(Duration::from_secs(8))
            .build()?;
        Ok(Self {
            client,
            limits,
            cache: Arc::new(Mutex::new(HashMap::new())),
            domain_slots: Arc::new(Mutex::new(HashMap::new())),
        })
    }

    pub async fn fetch(&self, raw_url: &str) -> Result<FetchedPage, FetchError> {
        let key = crate::util::normalize_url(raw_url);
        let slot = {
            let mut cache = self.cache.lock().await;
            cache
                .entry(key.clone())
                .or_insert_with(|| Arc::new(Mutex::new(None)))
                .clone()
        };
        let mut slot = slot.lock().await;
        if let Some(page) = slot.as_ref() {
            return Ok(page.clone());
        }
        let page = self.fetch_inner(raw_url).await?;
        *slot = Some(page.clone());
        Ok(page)
    }

    pub async fn fetch_many(
        &self,
        urls: &[String],
    ) -> Vec<(String, Result<FetchedPage, FetchError>)> {
        let concurrency = self.limits.concurrency.clamp(1, 16);
        stream::iter(urls.iter().cloned())
            .map(|url| {
                let this = self.clone();
                async move {
                    let result = this.fetch(&url).await;
                    (url, result)
                }
            })
            .buffer_unordered(concurrency)
            .collect()
            .await
    }

    async fn fetch_inner(&self, raw_url: &str) -> Result<FetchedPage, FetchError> {
        let mut last_error = None;
        for attempt in 0..3 {
            if attempt > 0 {
                let backoff = Duration::from_millis(500 * (1 << (attempt - 1)));
                tokio::time::sleep(backoff).await;
            }
            match self.request_with_redirects(raw_url).await {
                Ok((final_url, body)) => {
                    return extract_article(&body, &final_url, self.limits.max_chars);
                }
                Err(FetchError::Status { status, url }) => {
                    if status == 429 || status >= 500 {
                        last_error = Some(FetchError::Status { status, url });
                        continue;
                    }
                    return Err(FetchError::Status { status, url });
                }
                Err(FetchError::Http(error)) if error.is_timeout() || error.is_connect() => {
                    last_error = Some(FetchError::Http(error));
                }
                Err(error) => return Err(error),
            }
        }
        Err(last_error.unwrap_or_else(|| FetchError::InvalidUrl(raw_url.to_string())))
    }

    async fn request_with_redirects(&self, raw_url: &str) -> Result<(String, String), FetchError> {
        let mut current = Url::parse(raw_url)
            .map_err(|error| FetchError::InvalidUrl(format!("{raw_url}: {error}")))?;
        for _ in 0..=4 {
            let public = validate_public_url(&current).await?;
            self.throttle(public.host_str().unwrap_or_default()).await;

            let response = self
                .client
                .get(current.clone())
                .header(
                    "accept",
                    "text/html,application/xhtml+xml,text/plain;q=0.8,*/*;q=0.1",
                )
                .header("accept-language", "en-AU,en;q=0.8")
                .send()
                .await?;
            let status = response.status();
            if status.is_redirection() {
                let location = response
                    .headers()
                    .get(reqwest::header::LOCATION)
                    .and_then(|value| value.to_str().ok())
                    .ok_or_else(|| {
                        FetchError::InvalidUrl(format!("{} redirected without Location", current))
                    })?;
                current = current.join(location).map_err(|error| {
                    FetchError::InvalidUrl(format!("bad redirect from {current}: {error}"))
                })?;
                continue;
            }
            if !status.is_success() {
                return Err(FetchError::Status {
                    status: status.as_u16(),
                    url: current.to_string(),
                });
            }
            if let Some(length) = response.content_length()
                && length as usize > self.limits.max_bytes
            {
                return Err(FetchError::TooLarge);
            }
            if let Some(kind) = response
                .headers()
                .get(reqwest::header::CONTENT_TYPE)
                .and_then(|value| value.to_str().ok())
            {
                let kind = kind.to_ascii_lowercase();
                if !(kind.contains("html") || kind.contains("text/plain") || kind.contains("xml")) {
                    return Err(FetchError::Unsupported(kind));
                }
            }
            let mut response = response;
            let mut body = Vec::new();
            while let Some(chunk) = response.chunk().await? {
                if body.len() + chunk.len() > self.limits.max_bytes {
                    return Err(FetchError::TooLarge);
                }
                body.extend_from_slice(&chunk);
            }
            let text = String::from_utf8_lossy(&body).into_owned();
            return Ok((current.to_string(), text));
        }
        Err(FetchError::InvalidUrl("too many redirects".into()))
    }

    async fn throttle(&self, host: &str) {
        if self.limits.per_domain_delay.is_zero() {
            return;
        }
        let wait = {
            let mut slots = self.domain_slots.lock().await;
            let now = Instant::now();
            let earliest = slots.get(host).copied().unwrap_or(now);
            let start = earliest.max(now);
            slots.insert(host.to_string(), start + self.limits.per_domain_delay);
            start.saturating_duration_since(now)
        };
        if !wait.is_zero() {
            tokio::time::sleep(wait).await;
        }
    }
}

async fn validate_public_url(url: &Url) -> Result<Url, FetchError> {
    if !matches!(url.scheme(), "http" | "https") {
        return Err(FetchError::InvalidUrl(
            "only http and https are allowed".into(),
        ));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(FetchError::InvalidUrl(
            "credentials in URLs are not allowed".into(),
        ));
    }
    match url.port() {
        None | Some(80) | Some(443) => {}
        Some(port) => {
            return Err(FetchError::InvalidUrl(format!(
                "port {port} is not allowed"
            )));
        }
    }
    let host = url
        .host_str()
        .ok_or_else(|| FetchError::InvalidUrl("URL has no host".into()))?;
    if host.eq_ignore_ascii_case("localhost")
        || host.ends_with(".localhost")
        || host.ends_with(".local")
        || host.ends_with(".internal")
        || host.eq_ignore_ascii_case("metadata.google.internal")
    {
        return Err(FetchError::Blocked(host.to_string()));
    }
    if let Ok(ip) = host.parse::<IpAddr>() {
        if !is_global(ip) {
            return Err(FetchError::Blocked(host.to_string()));
        }
        return Ok(url.clone());
    }
    if !host.contains('.') {
        return Err(FetchError::Blocked(format!("single-label host {host}")));
    }
    let port = url.port_or_known_default().unwrap_or(443);
    let addresses = tokio::net::lookup_host((host, port))
        .await
        .map_err(|error| FetchError::InvalidUrl(format!("cannot resolve {host}: {error}")))?;
    let mut found = false;
    for address in addresses {
        found = true;
        if !is_global(address.ip()) {
            return Err(FetchError::Blocked(address.ip().to_string()));
        }
    }
    if !found {
        return Err(FetchError::InvalidUrl(format!("cannot resolve {host}")));
    }
    Ok(url.clone())
}

fn is_global(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => {
            !(ip.is_private()
                || ip.is_loopback()
                || ip.is_link_local()
                || ip.is_broadcast()
                || ip.is_documentation()
                || ip.is_unspecified()
                || ip.is_multicast()
                || ip.octets()[0] == 0
                || (ip.octets()[0] == 100 && (64..=127).contains(&ip.octets()[1]))
                || (ip.octets()[0] == 198 && (18..=19).contains(&ip.octets()[1]))
                || ip.octets()[0] >= 240)
        }
        IpAddr::V6(ip) => {
            if let Some(v4) = ip.to_ipv4_mapped() {
                return is_global(IpAddr::V4(v4));
            }
            let segments = ip.segments();
            let documentation = segments[0] == 0x2001 && segments[1] == 0x0db8;
            !(ip.is_loopback()
                || ip.is_unspecified()
                || ip.is_multicast()
                || ip.is_unique_local()
                || ip.is_unicast_link_local()
                || documentation)
        }
    }
}

pub(crate) fn extract_article(
    html: &str,
    url: &str,
    max_chars: usize,
) -> Result<FetchedPage, FetchError> {
    let options = ReadabilityOptions::builder().build();
    let readability = Readability::new(html, Some(url), Some(options))
        .map_err(|error| FetchError::InvalidUrl(error.to_string()))?;
    let article = readability.parse().ok_or(FetchError::NoArticle)?;
    let title = article
        .title
        .clone()
        .filter(|title| !title.trim().is_empty())
        .unwrap_or_else(|| {
            Url::parse(url)
                .ok()
                .and_then(|url| url.host_str().map(ToString::to_string))
                .unwrap_or_else(|| "Untitled".to_string())
        });
    let text = article
        .text_content
        .clone()
        .or_else(|| article.content.as_deref().map(crate::search::strip_tags))
        .unwrap_or_default();
    let cleaned = clean_article_text(&text);
    if cleaned.chars().count() < 200 {
        return Err(FetchError::NoArticle);
    }
    let word_count = cleaned.split_whitespace().count();
    let (text, truncated) = truncate_chars(&cleaned, max_chars);
    Ok(FetchedPage {
        url: url.to_string(),
        final_url: url.to_string(),
        title: normalize_whitespace(&title),
        text,
        site: article.site_name.unwrap_or_default(),
        byline: article.byline,
        published: article.published_time.as_deref().and_then(parse_datetime),
        truncated,
        word_count,
    })
}

fn clean_article_text(text: &str) -> String {
    let mut lines: Vec<String> = Vec::new();
    let mut blank = 0;
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            blank += 1;
            if blank == 1 && !lines.is_empty() {
                lines.push(String::new());
            }
        } else {
            blank = 0;
            lines.push(line.to_string());
        }
    }
    while lines.last().map(String::is_empty).unwrap_or(false) {
        lines.pop();
    }
    lines.join("\n").trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_article_body_and_metadata() {
        let html = include_str!("../tests/fixtures/article.html");
        let page = extract_article(html, "https://example.com/news/story", 10_000).unwrap();
        assert!(page.title.contains("Budget"));
        assert!(page.text.contains("Treasurer"));
        assert!(page.text.len() > 200);
        assert!(page.published.is_some());
        assert!(!page.truncated);
    }

    #[test]
    fn truncates_long_articles() {
        let html = include_str!("../tests/fixtures/article.html");
        let page = extract_article(html, "https://example.com/news/story", 250).unwrap();
        assert!(page.truncated);
        assert_eq!(page.text.chars().count(), 250);
    }

    #[test]
    fn rejects_navigation_only_pages() {
        let html = "<html><body><nav>Home About Contact</nav></body></html>";
        assert!(matches!(
            extract_article(html, "https://example.com", 1000),
            Err(FetchError::NoArticle)
        ));
    }

    #[tokio::test]
    async fn blocks_private_networks() {
        for url in [
            "http://127.0.0.1/",
            "http://10.0.0.1/",
            "http://[::1]/",
            "http://169.254.169.254/latest/meta-data",
            "http://localhost:80/",
            "file:///etc/passwd",
        ] {
            let parsed = Url::parse(url).unwrap();
            assert!(validate_public_url(&parsed).await.is_err(), "{url}");
        }
    }
}
