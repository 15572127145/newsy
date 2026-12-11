use std::collections::HashSet;
use std::io::Write;
use std::path::Path;

use anyhow::{Context, Result, anyhow};
use chrono::{DateTime, NaiveDate, NaiveDateTime, TimeZone, Utc};
use chrono_tz::Tz;
use rand::RngExt;
use url::Url;

/// Character count is not token count, but a 4:1 ratio is close enough for
/// admission control. It deliberately over-estimates short strings.
pub fn estimate_tokens(text: &str) -> u64 {
    (text.chars().count() as u64).div_ceil(4)
}

pub fn truncate_chars(text: &str, max: usize) -> (String, bool) {
    if text.chars().count() <= max {
        return (text.to_string(), false);
    }
    let cut = text
        .char_indices()
        .nth(max)
        .map(|(i, _)| i)
        .unwrap_or(text.len());
    (text[..cut].to_string(), true)
}

pub fn normalize_whitespace(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn normalize_title(title: &str) -> String {
    let lowered = title.to_lowercase();
    let mut out = String::with_capacity(lowered.len());
    for ch in lowered.chars() {
        if ch.is_alphanumeric() {
            out.push(ch);
        } else if !out.ends_with(' ') {
            out.push(' ');
        }
    }
    out.trim().to_string()
}

const STOPWORDS: &[&str] = &[
    "the", "a", "an", "and", "or", "but", "of", "to", "in", "on", "for", "at", "by", "with",
    "from", "as", "is", "are", "was", "were", "be", "been", "it", "its", "this", "that", "these",
    "those", "after", "before", "over", "under", "into", "about", "says", "said", "new", "will",
];

fn title_tokens(title: &str) -> HashSet<String> {
    normalize_title(title)
        .split_whitespace()
        .filter(|word| word.chars().count() > 2 && !STOPWORDS.contains(word))
        .map(ToString::to_string)
        .collect()
}

/// Headline similarity is used to collapse wire copies that have different URLs.
pub fn similar_title(a: &str, b: &str) -> bool {
    let left = title_tokens(a);
    let right = title_tokens(b);
    if left.is_empty() || right.is_empty() {
        return normalize_title(a) == normalize_title(b);
    }
    let intersection = left.intersection(&right).count() as f64;
    let union = left.union(&right).count() as f64;
    intersection / union >= 0.6
}

/// Normalise a URL for deduplication. Fragments and campaign parameters are
/// dropped; the remaining query is kept because it can select an article.
pub fn normalize_url(raw: &str) -> String {
    let Ok(mut url) = Url::parse(raw) else {
        return raw.trim().to_lowercase();
    };
    url.set_fragment(None);
    let keep: Vec<(String, String)> = url
        .query_pairs()
        .filter(|(k, _)| {
            let key = k.to_ascii_lowercase();
            !key.starts_with("utm_")
                && !matches!(
                    key.as_str(),
                    "fbclid"
                        | "gclid"
                        | "dclid"
                        | "mc_cid"
                        | "mc_eid"
                        | "igshid"
                        | "at_medium"
                        | "at_campaign"
                        | "at_custom1"
                        | "at_custom2"
                        | "cmpid"
                        | "ocid"
                        | "ref_src"
                )
        })
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    if keep.is_empty() {
        url.set_query(None);
    } else {
        let mut pairs = url.query_pairs_mut();
        pairs.clear();
        for (key, value) in keep {
            pairs.append_pair(&key, &value);
        }
        pairs.finish();
    }
    let mut path = url.path().to_string();
    if path.len() > 1 && path.ends_with('/') {
        path.pop();
        url.set_path(&path);
    }
    let host = url
        .host_str()
        .unwrap_or_default()
        .trim_end_matches('.')
        .to_ascii_lowercase();
    let _ = url.set_host(Some(&host));
    if let Some(port) = url.port() {
        let default = matches!((url.scheme(), port), ("http", 80) | ("https", 443));
        if default {
            let _ = url.set_port(None);
        }
    }
    url.to_string()
}

/// Parse the several timestamp shapes that feeds and article metadata use.
pub fn parse_datetime(raw: &str) -> Option<DateTime<Utc>> {
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(raw) {
        return Some(dt.with_timezone(&Utc));
    }
    if let Ok(dt) = DateTime::parse_from_rfc2822(raw) {
        return Some(dt.with_timezone(&Utc));
    }
    for format in [
        "%Y-%m-%dT%H:%M:%S%.f%:z",
        "%Y-%m-%d %H:%M:%S",
        "%Y-%m-%dT%H:%M:%S",
        "%Y-%m-%d",
        "%d %b %Y %H:%M:%S %z",
    ] {
        if let Ok(dt) = NaiveDateTime::parse_from_str(raw, format) {
            return Some(Utc.from_utc_datetime(&dt));
        }
        if let Ok(date) = NaiveDate::parse_from_str(raw, format) {
            return date
                .and_hms_opt(0, 0, 0)
                .map(|dt| Utc.from_utc_datetime(&dt));
        }
    }
    None
}

pub fn parse_timezone(name: &str) -> Result<Tz> {
    name.parse::<Tz>()
        .map_err(|_| anyhow!("unknown timezone: {name}"))
}

pub fn parse_send_time(value: &str) -> Result<(u32, u32)> {
    let (hour, minute) = value
        .split_once(':')
        .ok_or_else(|| anyhow!("send time must be HH:MM"))?;
    let hour: u32 = hour.parse().context("send time hour")?;
    let minute: u32 = minute.parse().context("send time minute")?;
    if hour > 23 || minute > 59 {
        return Err(anyhow!("send time must be between 00:00 and 23:59"));
    }
    Ok((hour, minute))
}

/// YYYY-MM-DD in the configured timezone.
pub fn local_date(tz: Tz, instant: DateTime<Utc>) -> String {
    instant.with_timezone(&tz).format("%Y-%m-%d").to_string()
}

pub fn day_bounds_utc(tz: Tz, instant: DateTime<Utc>) -> (DateTime<Utc>, DateTime<Utc>) {
    let local = instant.with_timezone(&tz);
    let start = local
        .date_naive()
        .and_hms_opt(0, 0, 0)
        .and_then(|naive| tz.from_local_datetime(&naive).earliest())
        .map(|dt| dt.with_timezone(&Utc))
        .unwrap_or(instant);
    (start, start + chrono::Duration::days(1))
}

pub fn week_start_utc(tz: Tz, instant: DateTime<Utc>) -> DateTime<Utc> {
    use chrono::Datelike;
    let local = instant.with_timezone(&tz);
    let days = local.weekday().num_days_from_monday();
    let date = local.date_naive() - chrono::Duration::days(i64::from(days));
    date.and_hms_opt(0, 0, 0)
        .and_then(|naive| tz.from_local_datetime(&naive).earliest())
        .map(|dt| dt.with_timezone(&Utc))
        .unwrap_or(instant)
}

pub fn month_start_utc(tz: Tz, instant: DateTime<Utc>) -> DateTime<Utc> {
    use chrono::Datelike;
    let local = instant.with_timezone(&tz);
    let date = local.date_naive().with_day(1).unwrap_or(local.date_naive());
    date.and_hms_opt(0, 0, 0)
        .and_then(|naive| tz.from_local_datetime(&naive).earliest())
        .map(|dt| dt.with_timezone(&Utc))
        .unwrap_or(instant)
}

pub fn format_usd(micros: u64) -> String {
    if micros == 0 {
        return "$0.00".to_string();
    }
    if micros < 100_000 {
        format!("${:.4}", micros as f64 / 1_000_000.0)
    } else {
        format!("${:.2}", micros as f64 / 1_000_000.0)
    }
}

pub fn pairing_code() -> String {
    const ALPHABET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
    let mut rng = rand::rng();
    (0..8)
        .map(|_| ALPHABET[rng.random_range(0..ALPHABET.len())] as char)
        .collect()
}

/// Write a file atomically, applying the requested mode on unix before the
/// rename so secrets are never briefly world-readable.
pub fn atomic_write(path: &Path, contents: &str, mode: Option<u32>) -> Result<()> {
    let dir = path
        .parent()
        .ok_or_else(|| anyhow!("path has no parent: {}", path.display()))?;
    std::fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
    let tmp = dir.join(format!(
        ".{}.{}.{}.tmp",
        path.file_name().and_then(|n| n.to_str()).unwrap_or("newsy"),
        std::process::id(),
        rand::rng().random::<u64>()
    ));
    {
        let mut file = std::fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&tmp)
            .with_context(|| format!("create {}", tmp.display()))?;
        file.write_all(contents.as_bytes())?;
        file.sync_all()?;
    }
    #[cfg(unix)]
    if let Some(mode) = mode {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(mode))?;
    }
    #[cfg(not(unix))]
    let _ = mode;
    #[cfg(windows)]
    if path.exists() {
        // Windows rename does not replace an existing file.
        std::fs::remove_file(path).with_context(|| format!("remove old {}", path.display()))?;
    }
    std::fs::rename(&tmp, path).with_context(|| format!("replace {}", path.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalise_url_drops_tracking_and_fragment() {
        assert_eq!(
            normalize_url("HTTPS://Example.com:443/a/?utm_source=x&b=2#frag"),
            "https://example.com/a?b=2"
        );
        assert_eq!(
            normalize_url("https://example.com/"),
            "https://example.com/"
        );
        assert_eq!(
            normalize_url("https://example.com/a/"),
            "https://example.com/a"
        );
    }

    #[test]
    fn similar_headlines_collapse_wire_copies() {
        assert!(similar_title(
            "Israel's new PM chairs first cabinet meeting",
            "Israel new PM chairs first cabinet meeting"
        ));
        assert!(!similar_title(
            "Markets rally on rate cut",
            "Cyclone hits the Maldives"
        ));
    }

    #[test]
    fn token_estimate_rounds_up() {
        assert_eq!(estimate_tokens(""), 0);
        assert_eq!(estimate_tokens("abcd"), 1);
        assert_eq!(estimate_tokens("abcde"), 2);
    }

    #[test]
    fn datetime_shapes() {
        assert!(parse_datetime("2026-12-11T07:32:47+00:00").is_some());
        assert!(parse_datetime("Fri, 11 Dec 2026 07:32:47 GMT").is_some());
        assert!(parse_datetime("2026-12-11T07:32:47Z").is_some());
        assert!(parse_datetime("not a date").is_none());
    }

    #[test]
    fn send_time_validation() {
        assert_eq!(parse_send_time("10:00").unwrap(), (10, 0));
        assert!(parse_send_time("24:00").is_err());
        assert!(parse_send_time("10").is_err());
    }

    #[test]
    fn usd_format() {
        assert_eq!(format_usd(0), "$0.00");
        assert_eq!(format_usd(3400), "$0.0034");
        assert_eq!(format_usd(1_240_000), "$1.24");
    }
}
