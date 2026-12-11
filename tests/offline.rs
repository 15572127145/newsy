use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use chrono::Utc;
use serde_json::json;

use newsy::agent::{Agent, AgentDeps, RunRequest};
use newsy::config::{Paths, Settings};
use newsy::delivery::{DeliveryChannel, DeliveryError, DeliveryReceipt, DeliveryRequest};
use newsy::fetch::{FetchLimits, Fetcher};
use newsy::llm::{LlmError, LlmProvider, LlmRequest, LlmTurn, ToolCall, Usage};
use newsy::report::Briefing;
use newsy::search::{SearchError, SearchHit, SearchProvider, SearchRequest};
use newsy::store::Store;

struct MockLlm {
    turns: Mutex<VecDeque<LlmTurn>>,
    requests: Arc<Mutex<Vec<LlmRequest>>>,
}

#[async_trait]
impl LlmProvider for MockLlm {
    fn name(&self) -> &str {
        "mock"
    }
    fn model(&self) -> &str {
        "mock-model"
    }
    async fn complete(&self, request: LlmRequest) -> Result<LlmTurn, LlmError> {
        self.requests.lock().unwrap().push(request);
        self.turns
            .lock()
            .unwrap()
            .pop_front()
            .ok_or_else(|| LlmError::Decode("mock script exhausted".into()))
    }
}

struct MockSearch;

#[async_trait]
impl SearchProvider for MockSearch {
    fn name(&self) -> &str {
        "mock-search"
    }
    async fn check(&self) -> Result<(), SearchError> {
        Ok(())
    }
    async fn search(&self, _request: SearchRequest) -> Result<Vec<SearchHit>, SearchError> {
        Ok(vec![SearchHit {
            title: "A significant story".into(),
            url: "https://example.com/a?utm_source=test".into(),
            snippet: "Something happened and it matters.".into(),
            published: Some(Utc::now()),
            source: "Example".into(),
            category: "world".into(),
        }])
    }
}

#[derive(Default)]
struct MockDelivery {
    sent: Mutex<Vec<String>>,
}

#[async_trait]
impl DeliveryChannel for MockDelivery {
    fn id(&self) -> &str {
        "mock"
    }
    async fn deliver(
        &self,
        request: &DeliveryRequest,
    ) -> Result<Vec<DeliveryReceipt>, DeliveryError> {
        self.sent.lock().unwrap().push(request.markdown.clone());
        Ok(vec![DeliveryReceipt {
            channel: "mock".into(),
            chat_id: Some(1),
            message_id: Some(1),
            chunk_index: 0,
            excerpt: "ok".into(),
        }])
    }
}

fn turn(calls: Vec<ToolCall>, text: &str) -> LlmTurn {
    LlmTurn {
        text: text.to_string(),
        tool_calls: calls,
        usage: Usage {
            input_tokens: 800,
            output_tokens: 200,
            cached_input_tokens: 0,
        },
        stop_reason: Some("stop".into()),
        replay: None,
    }
}

fn report_markdown() -> String {
    let body = "The budget update offered limited relief and revised the deficit forecast. \
Economists said the measures were unlikely to change the inflation outlook. \
The opposition said households were still under pressure from rent and insurance. "
        .repeat(2);
    format!("## Top stories\n### [A significant story](https://example.com/a)\n{body}\n")
}

fn search_call() -> ToolCall {
    ToolCall {
        id: "call_1".into(),
        name: "web_search".into(),
        arguments: json!({"query": "australia budget"}),
    }
}

fn send_report_call() -> ToolCall {
    ToolCall {
        id: "call_2".into(),
        name: "send_report".into(),
        arguments: json!({"markdown": report_markdown()}),
    }
}

async fn setup(
    turns: Vec<LlmTurn>,
    tool_calls: usize,
    tokens: u64,
    max_turns: usize,
) -> (
    tempfile::TempDir,
    Agent,
    Settings,
    Arc<Mutex<Vec<LlmRequest>>>,
) {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::for_home(dir.path());
    let mut settings = Settings::load_with_env(paths.clone(), |_| None).unwrap();
    settings.config.limits.tool_calls = tool_calls;
    settings.config.limits.total_tokens = tokens;
    settings.config.limits.max_model_turns = max_turns;
    settings.secrets.llm.api_key = Some("unused".into());
    let store = Store::open(&paths.database()).await.unwrap();
    let briefing = Briefing::load(&paths.briefing(&settings.config)).unwrap();
    let fetcher = Fetcher::new(FetchLimits {
        concurrency: 1,
        timeout: Duration::from_secs(1),
        max_chars: 2000,
        per_domain_delay: Duration::ZERO,
        max_bytes: 100_000,
    })
    .unwrap();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let deps = AgentDeps {
        settings: settings.clone(),
        store,
        llm: Arc::new(MockLlm {
            turns: Mutex::new(turns.into()),
            requests: requests.clone(),
        }),
        search: Arc::new(MockSearch),
        fetcher,
        briefing,
    };
    (dir, Agent::new(deps), settings, requests)
}

#[tokio::test]
async fn dry_run_style_report_uses_search_and_send_report() {
    let (_dir, agent, _settings, requests) = setup(
        vec![
            turn(vec![search_call()], ""),
            turn(vec![send_report_call()], ""),
            turn(vec![send_report_call()], ""),
        ],
        6,
        20_000,
        4,
    )
    .await;
    let outcome = agent
        .report(RunRequest {
            trigger: "dry-run".into(),
            now: Utc::now(),
        })
        .await
        .unwrap();
    assert!(outcome.markdown.contains("A significant story"));
    assert!(outcome.markdown.contains("Newsy | 3000 tokens"));
    assert_eq!(outcome.tool_calls, 1);
    assert!(
        outcome
            .warnings
            .iter()
            .any(|w| w.contains("heading missing"))
    );
    let requests = requests.lock().unwrap();
    assert_eq!(requests.len(), 3);
    let review_sent = requests[2].messages.iter().any(|message| {
        message.content.contains("fact_check_required") || message.content.contains("fact-check")
    });
    assert!(
        review_sent,
        "the first submission should trigger a fact-check pass"
    );
}

#[tokio::test]
async fn tool_budget_stops_a_runaway_agent() {
    let (_dir, agent, _settings, _requests) = setup(
        vec![
            turn(vec![search_call()], ""),
            turn(vec![search_call()], ""),
            turn(vec![search_call()], ""),
        ],
        1,
        20_000,
        3,
    )
    .await;
    let error = agent
        .report(RunRequest {
            trigger: "dry-run".into(),
            now: Utc::now(),
        })
        .await
        .unwrap_err();
    assert!(error.to_string().contains("did not produce a report"));
}

#[tokio::test]
async fn token_budget_is_enforced_before_the_model_call() {
    let (_dir, agent, _settings, _requests) = setup(
        vec![
            turn(vec![search_call()], ""),
            turn(vec![send_report_call()], ""),
        ],
        6,
        1200,
        4,
    )
    .await;
    let error = agent
        .report(RunRequest {
            trigger: "dry-run".into(),
            now: Utc::now(),
        })
        .await
        .unwrap_err();
    assert!(error.to_string().contains("token budget"));
}

#[tokio::test]
async fn followup_returns_an_answer_without_a_report() {
    let (_dir, agent, _settings, _requests) = setup(
        vec![turn(vec![], "It was confirmed by two independent outlets.")],
        4,
        10_000,
        3,
    )
    .await;
    let answer = agent
        .followup("Was it confirmed?", "A story excerpt")
        .await
        .unwrap();
    assert!(answer.text.contains("confirmed"));
}

#[tokio::test]
async fn mock_delivery_receives_the_report() {
    let channel = MockDelivery::default();
    let receipts = channel
        .deliver(&DeliveryRequest {
            report_id: 1,
            markdown: report_markdown(),
        })
        .await
        .unwrap();
    assert_eq!(receipts.len(), 1);
    assert_eq!(channel.sent.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn memory_suppresses_unchanged_headlines_in_prompt() {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::for_home(dir.path());
    let settings = Settings::load_with_env(paths.clone(), |_| None).unwrap();
    let store = Store::open(&paths.database()).await.unwrap();
    let now = Utc::now();
    store
        .save_report(
            &newsy::store::NewReport {
                created_at: now,
                local_date: "2026-12-10".into(),
                markdown: "old".into(),
                tokens: 1,
                cost_micros: 1,
            },
            &[newsy::report::StoryRef {
                title: "A significant story".into(),
                url: "https://example.com/a".into(),
                norm_url: "https://example.com/a".into(),
                norm_title: "a significant story".into(),
            }],
        )
        .await
        .unwrap();
    let recent = store
        .recent_stories(now - chrono::Duration::days(14), 10)
        .await
        .unwrap();
    assert_eq!(recent.len(), 1);
    let prompt = newsy::report::user_prompt(
        &settings.config,
        &Briefing::load(&paths.briefing(&settings.config)).unwrap(),
        now - chrono::Duration::hours(24),
        now,
        settings.timezone().unwrap(),
        &format!("- {} | {}", recent[0].title, recent[0].url),
    );
    assert!(prompt.contains("A significant story"));
    assert!(prompt.contains("do not repeat"));
}
