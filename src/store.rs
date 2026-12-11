use std::path::Path;
use std::str::FromStr;

use anyhow::{Context, Result};
use chrono::{DateTime, SecondsFormat, Utc};
use sqlx::Row;
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous};

use crate::llm::Usage;
use crate::report::StoryRef;

#[derive(Clone)]
pub struct Store {
    pool: sqlx::SqlitePool,
}

#[derive(Clone, Debug)]
pub struct NewReport {
    pub created_at: DateTime<Utc>,
    pub local_date: String,
    pub markdown: String,
    pub tokens: u64,
    pub cost_micros: u64,
}

#[derive(Clone, Debug)]
pub struct StoredReport {
    pub id: i64,
    pub created_at: String,
    pub local_date: String,
    pub markdown: String,
    pub story_count: i64,
    pub tokens: i64,
    pub cost_micros: i64,
}

#[derive(Clone, Debug)]
pub struct ReportSummary {
    pub id: i64,
    pub local_date: String,
    pub created_at: String,
    pub story_count: i64,
    pub tokens: i64,
    pub cost_micros: i64,
}

#[derive(Clone, Debug)]
pub struct StoryRecord {
    pub title: String,
    pub url: String,
    pub norm_url: String,
    pub norm_title: String,
    pub created_at: String,
}

#[derive(Clone, Debug)]
pub struct RunRecord {
    pub id: i64,
    pub started_at: String,
    pub finished_at: Option<String>,
    pub trigger: String,
    pub status: String,
    pub error: Option<String>,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub cost_micros: i64,
}

#[derive(Clone, Debug, Default)]
pub struct CostSummary {
    pub today_micros: u64,
    pub week_micros: u64,
    pub month_micros: u64,
    pub today_tokens: u64,
    pub week_tokens: u64,
    pub month_tokens: u64,
}

#[derive(Clone, Debug)]
pub struct ReplyContext {
    pub report_id: i64,
    pub excerpt: String,
}

#[derive(Clone, Debug)]
pub struct DeliveryInsert {
    pub report_id: i64,
    pub channel: String,
    pub chat_id: Option<i64>,
    pub message_id: Option<i64>,
    pub chunk_index: usize,
    pub excerpt: String,
    pub status: String,
}

impl Store {
    pub async fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("create {}", parent.display()))?;
        }
        let options = SqliteConnectOptions::from_str(&format!("sqlite://{}", path.display()))
            .with_context(|| format!("open {}", path.display()))?
            .create_if_missing(true)
            .journal_mode(SqliteJournalMode::Wal)
            .synchronous(SqliteSynchronous::Normal)
            .busy_timeout(std::time::Duration::from_secs(10));
        let pool = SqlitePoolOptions::new()
            .max_connections(5)
            .connect_with(options)
            .await
            .with_context(|| format!("connect {}", path.display()))?;
        sqlx::migrate!("./migrations")
            .run(&pool)
            .await
            .context("run database migrations")?;
        Ok(Self { pool })
    }

    pub async fn start_run(&self, trigger: &str, started_at: DateTime<Utc>) -> Result<i64> {
        let result =
            sqlx::query("INSERT INTO runs (started_at, trigger, status) VALUES (?, ?, 'running')")
                .bind(ts(started_at))
                .bind(trigger)
                .execute(&self.pool)
                .await?;
        Ok(result.last_insert_rowid())
    }

    pub async fn finish_run(
        &self,
        run_id: i64,
        status: &str,
        report_id: Option<i64>,
        usage: Usage,
        cost_micros: u64,
        error: Option<&str>,
    ) -> Result<()> {
        sqlx::query(
            "UPDATE runs SET finished_at = ?, status = ?, report_id = ?, input_tokens = ?, \
             output_tokens = ?, cost_micros = ?, error = ? WHERE id = ?",
        )
        .bind(ts(Utc::now()))
        .bind(status)
        .bind(report_id)
        .bind(usage.input_tokens as i64)
        .bind(usage.output_tokens as i64)
        .bind(cost_micros as i64)
        .bind(error.map(|value| value.chars().take(1000).collect::<String>()))
        .bind(run_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn save_report(&self, report: &NewReport, stories: &[StoryRef]) -> Result<i64> {
        let mut tx = self.pool.begin().await?;
        let result = sqlx::query(
            "INSERT INTO reports (created_at, local_date, markdown, story_count, tokens, cost_micros) \
             VALUES (?, ?, ?, ?, ?, ?)",
        )
        .bind(ts(report.created_at))
        .bind(&report.local_date)
        .bind(&report.markdown)
        .bind(stories.len() as i64)
        .bind(report.tokens as i64)
        .bind(report.cost_micros as i64)
        .execute(&mut *tx)
        .await?;
        let report_id = result.last_insert_rowid();
        for story in stories {
            sqlx::query(
                "INSERT INTO stories (report_id, title, url, norm_url, norm_title, created_at) \
                 VALUES (?, ?, ?, ?, ?, ?)",
            )
            .bind(report_id)
            .bind(&story.title)
            .bind(&story.url)
            .bind(&story.norm_url)
            .bind(&story.norm_title)
            .bind(ts(report.created_at))
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(report_id)
    }

    pub async fn record_delivery(&self, delivery: &DeliveryInsert) -> Result<()> {
        sqlx::query(
            "INSERT INTO deliveries (report_id, channel, chat_id, message_id, chunk_index, excerpt, status, created_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(delivery.report_id)
        .bind(&delivery.channel)
        .bind(delivery.chat_id)
        .bind(delivery.message_id)
        .bind(delivery.chunk_index as i64)
        .bind(&delivery.excerpt)
        .bind(&delivery.status)
        .bind(ts(Utc::now()))
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn recent_stories(
        &self,
        since: DateTime<Utc>,
        limit: usize,
    ) -> Result<Vec<StoryRecord>> {
        let rows = sqlx::query(
            "SELECT title, url, norm_url, norm_title, created_at FROM stories \
             WHERE created_at >= ? ORDER BY created_at DESC LIMIT ?",
        )
        .bind(ts(since))
        .bind(limit as i64)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .map(|row| StoryRecord {
                title: row.get("title"),
                url: row.get("url"),
                norm_url: row.get("norm_url"),
                norm_title: row.get("norm_title"),
                created_at: row.get("created_at"),
            })
            .collect())
    }

    pub async fn history(&self, limit: usize) -> Result<Vec<ReportSummary>> {
        let rows = sqlx::query(
            "SELECT id, local_date, created_at, story_count, tokens, cost_micros FROM reports \
             ORDER BY created_at DESC LIMIT ?",
        )
        .bind(limit as i64)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .map(|row| ReportSummary {
                id: row.get("id"),
                local_date: row.get("local_date"),
                created_at: row.get("created_at"),
                story_count: row.get("story_count"),
                tokens: row.get("tokens"),
                cost_micros: row.get("cost_micros"),
            })
            .collect())
    }

    pub async fn get_report(&self, id: i64) -> Result<Option<StoredReport>> {
        let row = sqlx::query(
            "SELECT id, created_at, local_date, markdown, story_count, tokens, cost_micros \
             FROM reports WHERE id = ?",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(|row| StoredReport {
            id: row.get("id"),
            created_at: row.get("created_at"),
            local_date: row.get("local_date"),
            markdown: row.get("markdown"),
            story_count: row.get("story_count"),
            tokens: row.get("tokens"),
            cost_micros: row.get("cost_micros"),
        }))
    }

    pub async fn last_run(&self) -> Result<Option<RunRecord>> {
        let row = sqlx::query(
            "SELECT id, started_at, finished_at, trigger, status, error, input_tokens, output_tokens, cost_micros \
             FROM runs ORDER BY id DESC LIMIT 1",
        )
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(|row| RunRecord {
            id: row.get("id"),
            started_at: row.get("started_at"),
            finished_at: row.get("finished_at"),
            trigger: row.get("trigger"),
            status: row.get("status"),
            error: row.get("error"),
            input_tokens: row.get("input_tokens"),
            output_tokens: row.get("output_tokens"),
            cost_micros: row.get("cost_micros"),
        }))
    }

    pub async fn cost_summary(
        &self,
        today: DateTime<Utc>,
        week: DateTime<Utc>,
        month: DateTime<Utc>,
    ) -> Result<CostSummary> {
        let row = sqlx::query(
            "SELECT \
               COALESCE(SUM(CASE WHEN started_at >= ?1 AND status = 'ok' THEN cost_micros ELSE 0 END), 0) AS today_cost, \
               COALESCE(SUM(CASE WHEN started_at >= ?2 AND status = 'ok' THEN cost_micros ELSE 0 END), 0) AS week_cost, \
               COALESCE(SUM(CASE WHEN started_at >= ?3 AND status = 'ok' THEN cost_micros ELSE 0 END), 0) AS month_cost, \
               COALESCE(SUM(CASE WHEN started_at >= ?1 AND status = 'ok' THEN input_tokens + output_tokens ELSE 0 END), 0) AS today_tokens, \
               COALESCE(SUM(CASE WHEN started_at >= ?2 AND status = 'ok' THEN input_tokens + output_tokens ELSE 0 END), 0) AS week_tokens, \
               COALESCE(SUM(CASE WHEN started_at >= ?3 AND status = 'ok' THEN input_tokens + output_tokens ELSE 0 END), 0) AS month_tokens \
             FROM runs",
        )
        .bind(ts(today))
        .bind(ts(week))
        .bind(ts(month))
        .fetch_one(&self.pool)
        .await?;
        Ok(CostSummary {
            today_micros: row.get::<i64, _>("today_cost").max(0) as u64,
            week_micros: row.get::<i64, _>("week_cost").max(0) as u64,
            month_micros: row.get::<i64, _>("month_cost").max(0) as u64,
            today_tokens: row.get::<i64, _>("today_tokens").max(0) as u64,
            week_tokens: row.get::<i64, _>("week_tokens").max(0) as u64,
            month_tokens: row.get::<i64, _>("month_tokens").max(0) as u64,
        })
    }

    /// Returns true only for the first claim of a local date.
    pub async fn claim_slot(&self, slot_date: &str) -> Result<bool> {
        let result =
            sqlx::query("INSERT OR IGNORE INTO slots (slot_date, claimed_at) VALUES (?, ?)")
                .bind(slot_date)
                .bind(ts(Utc::now()))
                .execute(&self.pool)
                .await?;
        Ok(result.rows_affected() == 1)
    }

    pub async fn reply_context(
        &self,
        chat_id: i64,
        message_id: i64,
    ) -> Result<Option<ReplyContext>> {
        let row = sqlx::query(
            "SELECT report_id, excerpt FROM deliveries WHERE chat_id = ? AND message_id = ? LIMIT 1",
        )
        .bind(chat_id)
        .bind(message_id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(|row| ReplyContext {
            report_id: row.get("report_id"),
            excerpt: row.get("excerpt"),
        }))
    }
}

pub fn ts(value: DateTime<Utc>) -> String {
    value.to_rfc3339_opts(SecondsFormat::Secs, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn store() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("test.sqlite3")).await.unwrap();
        (dir, store)
    }

    fn story(url: &str) -> StoryRef {
        StoryRef {
            title: "A story".into(),
            url: url.into(),
            norm_url: crate::util::normalize_url(url),
            norm_title: "a story".into(),
        }
    }

    #[tokio::test]
    async fn reports_history_and_memory_roundtrip() {
        let (_dir, store) = store().await;
        let now = Utc::now();
        let report = NewReport {
            created_at: now,
            local_date: "2026-12-11".into(),
            markdown: "# Brief".into(),
            tokens: 1500,
            cost_micros: 3400,
        };
        let id = store
            .save_report(&report, &[story("https://example.com/a")])
            .await
            .unwrap();
        let stored = store.get_report(id).await.unwrap().unwrap();
        assert_eq!(stored.markdown, "# Brief");
        assert_eq!(stored.story_count, 1);
        let history = store.history(5).await.unwrap();
        assert_eq!(history.len(), 1);
        let recent = store
            .recent_stories(now - chrono::Duration::days(14), 10)
            .await
            .unwrap();
        assert_eq!(recent.len(), 1);
    }

    #[tokio::test]
    async fn run_costs_and_deliveries() {
        let (_dir, store) = store().await;
        let now = Utc::now();
        let run = store.start_run("manual", now).await.unwrap();
        store
            .finish_run(
                run,
                "ok",
                None,
                Usage {
                    input_tokens: 100,
                    output_tokens: 50,
                    cached_input_tokens: 0,
                },
                3400,
                None,
            )
            .await
            .unwrap();
        let costs = store
            .cost_summary(
                now - chrono::Duration::days(1),
                now - chrono::Duration::days(7),
                now - chrono::Duration::days(30),
            )
            .await
            .unwrap();
        assert_eq!(costs.today_micros, 3400);
        assert_eq!(costs.today_tokens, 150);

        let report = NewReport {
            created_at: now,
            local_date: "2026-12-11".into(),
            markdown: "# Brief".into(),
            tokens: 150,
            cost_micros: 3400,
        };
        let id = store.save_report(&report, &[]).await.unwrap();
        store
            .record_delivery(&DeliveryInsert {
                report_id: id,
                channel: "telegram".into(),
                chat_id: Some(42),
                message_id: Some(99),
                chunk_index: 0,
                excerpt: "part of the report".into(),
                status: "sent".into(),
            })
            .await
            .unwrap();
        let context = store.reply_context(42, 99).await.unwrap().unwrap();
        assert_eq!(context.report_id, id);
        assert!(store.reply_context(42, 100).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn slots_are_claimed_once() {
        let (_dir, store) = store().await;
        assert!(store.claim_slot("2026-12-11").await.unwrap());
        assert!(!store.claim_slot("2026-12-11").await.unwrap());
        assert!(store.claim_slot("2026-12-12").await.unwrap());
    }
}
